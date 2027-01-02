//! Blood cross-file resolver following `compiler/resolve/names.blood` and
//! `compiler/check/call/dot.blood` semantics.
//!
//! Emits only existing core relation kinds:
//! - `CALLS` (fast & full)
//! - `IMPORTS` (fast & full, manifest workspace/package links)
//! - `RESOURCE_DEPENDS_ON` (`needs_clause`, fast & full, expanding bundles)
//! - `CONFIGURES` (`provide`, fast & full, `S = L` exposes only `S`)
//! - `IMPLEMENTS` (full: `impl Trait for Type`, `@derive`, `layer`, `default_layer`)
//! - `OVERRIDES` (full: `impl` methods -> trait methods, `layer` ops -> service ops)
//! - `PARAM_TYPE`, `RETURNS_TYPE`, `USES_TYPE` (full; `fails_clause`, variants)
//! - `CONSTRUCTS` (full: named & contextual `.{}`)
//! - `TESTS` (fast & full: self-file `test_scope` marker; full only: covering edges)
use super::*;
use crate::syntax::blood::{
    is_blood_test_file, is_std_path, join_ns, CallTarget, DeclInfo, DeclKind, ExpectedType, Facts,
    RecvHint, Site, SiteKind, SiteScope, TypeExpr,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const KNOWN_DERIVES: &[&str] = &["Eq", "Ord", "Show", "Hash", "Default"];

const INTRINSIC_METHODS: &[&str] = &["copy", "clone", "to_owned"];

fn decl_kind_str(kind: DeclKind) -> &'static str {
    match kind {
        DeclKind::Namespace => "namespace",
        DeclKind::Function => "function",
        DeclKind::Method => "method",
        DeclKind::Struct => "struct",
        DeclKind::Enum => "enum",
        DeclKind::Trait => "trait",
        DeclKind::Impl => "impl",
        DeclKind::TypeAlias => "type",
        DeclKind::Constant => "constant",
        DeclKind::Service => "service",
        DeclKind::Layer => "layer",
        DeclKind::Bundle => "bundle",
        DeclKind::Test => "test",
        DeclKind::Field => "field",
        DeclKind::Variant => "variant",
    }
}

fn is_type_like_decl(kind: DeclKind) -> bool {
    matches!(
        kind,
        DeclKind::Struct
            | DeclKind::Enum
            | DeclKind::Trait
            | DeclKind::TypeAlias
            | DeclKind::Service
    )
}

fn is_callable_decl(kind: DeclKind) -> bool {
    matches!(
        kind,
        DeclKind::Function
            | DeclKind::Method
            | DeclKind::Layer
            | DeclKind::Struct
            | DeclKind::Variant
    )
}

fn is_scalar_name(s: &str) -> bool {
    matches!(
        s,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "int"
            | "uint"
            | "char"
    )
}

fn prelude_companion_ns(name: &str) -> Option<String> {
    match name {
        "str" => Some("std.text".to_owned()),
        "bool" => Some("std.bool".to_owned()),
        s if is_scalar_name(s) => Some(format!("std.{s}")),
        _ => None,
    }
}

fn norm_rel_path(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|&p| p != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn norm_dir(path: &str) -> String {
    let clean = norm_rel_path(path);
    match clean.rsplit_once('/') {
        Some((dir, _)) => dir.to_owned(),
        None => String::new(),
    }
}

fn join_dir(base: &str, rel: &str) -> String {
    let raw = if base.is_empty() {
        rel.to_owned()
    } else {
        format!("{base}/{rel}")
    };
    norm_rel_path(&raw)
}

fn is_ancestor_dir(parent: &str, child: &str) -> bool {
    if parent.is_empty() {
        return true;
    }
    child == parent
        || child
            .strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn glob_match_dir(pattern: &str, candidate: &str) -> bool {
    let pat = norm_rel_path(pattern.trim_end_matches('/'));
    let cand = norm_rel_path(candidate.trim_end_matches('/'));
    let mut p_segs: Vec<&str> = Vec::new();
    if !pat.is_empty() {
        for seg in pat.split('/') {
            if seg == "**" && p_segs.last() == Some(&"**") {
                continue;
            }
            p_segs.push(seg);
        }
    }
    let c_segs: Vec<&str> = if cand.is_empty() {
        Vec::new()
    } else {
        cand.split('/').collect()
    };
    glob_match_segs(&p_segs, &c_segs)
}

fn glob_match_segs(pat: &[&str], cand: &[&str]) -> bool {
    let clen = cand.len();
    let mut prev = vec![false; clen + 1];
    let mut curr = vec![false; clen + 1];
    prev[0] = true;
    for &p in pat {
        if p == "**" {
            curr[0] = prev[0];
            for j in 1..=clen {
                curr[j] = prev[j] || curr[j - 1];
            }
        } else {
            curr[0] = false;
            for j in 1..=clen {
                curr[j] = prev[j - 1] && glob_match_segment(p, cand[j - 1]);
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[clen]
}

fn glob_match_segment(pat: &str, text: &str) -> bool {
    if pat == "*" {
        return true;
    }
    if !pat.contains('*') {
        return pat == text;
    }
    let parts: Vec<&str> = pat.split('*').collect();
    let mut rest = text;
    if !parts[0].is_empty() {
        match rest.strip_prefix(parts[0]) {
            Some(r) => rest = r,
            None => return false,
        }
    }
    if let Some(last) = parts.last() {
        if !last.is_empty() {
            match rest.strip_suffix(last) {
                Some(r) => rest = r,
                None => return false,
            }
        }
    }
    if parts.len() > 2 {
        for mid in &parts[1..parts.len() - 1] {
            if mid.is_empty() {
                continue;
            }
            match rest.find(mid) {
                Some(i) => rest = &rest[i + mid.len()..],
                None => return false,
            }
        }
    }
    true
}

#[derive(Clone, Copy)]
struct DeclRef {
    facts_idx: usize,
    file_idx: usize,
    decl_idx: usize,
    sym_idx: usize,
}

impl PartialEq for DeclRef {
    fn eq(&self, other: &Self) -> bool {
        self.file_idx == other.file_idx && self.decl_idx == other.decl_idx
    }
}
impl Eq for DeclRef {}

impl std::hash::Hash for DeclRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.file_idx.hash(state);
        self.decl_idx.hash(state);
    }
}

struct PkgInfo {
    name: String,
    manifest_file_idx: Option<usize>,
    is_std: bool,
    deps: BTreeSet<String>,
    test_deps: BTreeSet<String>,
}

type DeclId = (usize, usize);

#[derive(Clone)]
enum ResolvedType {
    Decl {
        dref: DeclRef,
        pkg: String,
        key: String,
    },
    ScalarNs(String),
}

impl ResolvedType {
    fn key(&self) -> &str {
        match self {
            Self::Decl { key, .. } | Self::ScalarNs(key) => key.as_str(),
        }
    }
}

struct BloodEmitter {
    /// Deduplication map for emitted relations -> index in `pending_rels`.
    emitted: HashMap<(String, String, String, String), usize>,
    /// Buffered relations so duplicate `(from, to, kind, ev_kind)` accumulate up to 8 evidence entries.
    pending_rels: Vec<Relation>,
}

impl BloodEmitter {
    fn new() -> Self {
        Self {
            emitted: HashMap::new(),
            pending_rels: Vec::new(),
        }
    }

    fn emit_rel(&mut self, rel: Relation) {
        let ev_kind = rel
            .evidence
            .first()
            .map(|e| e.kind.clone())
            .unwrap_or_default();
        let key = (
            rel.from_id.clone(),
            rel.to_id.clone(),
            rel.kind.clone(),
            ev_kind,
        );
        if let Some(&idx) = self.emitted.get(&key) {
            let existing = &mut self.pending_rels[idx];
            for item in rel.evidence {
                let dup = existing.evidence.iter().any(|e| {
                    e.file_path == item.file_path
                        && e.start_line == item.start_line
                        && e.detail == item.detail
                });
                if !dup {
                    append_evidence(existing, item);
                }
            }
        } else {
            let idx = self.pending_rels.len();
            self.emitted.insert(key, idx);
            self.pending_rels.push(rel);
        }
    }

    fn emit_file_import(
        &mut self,
        from: &File,
        to: &File,
        ev_kind: &str,
        line: usize,
        detail: &str,
        reason: &str,
    ) {
        self.emit_rel(Relation {
            record_type: "relation",
            from_id: from.id.clone(),
            to_id: to.id.clone(),
            kind: "IMPORTS".into(),
            confidence: 1.0,
            reason: format!("Blood {reason}"),
            relation_scope: "file".into(),
            resolution: "import_resolved".into(),
            target_kind: "file".into(),
            evidence: vec![Evidence::new(ev_kind, &from.path, line, line, detail)],
            provenance: "EXTRACTED".into(),
            ..Default::default()
        });
    }

    fn emit_provide(
        &mut self,
        from_id: &str,
        service_id: &str,
        file: &File,
        line: usize,
        detail: &str,
    ) {
        self.emit_rel(Relation {
            record_type: "relation",
            from_id: from_id.to_owned(),
            to_id: service_id.to_owned(),
            kind: "CONFIGURES".into(),
            confidence: 1.0,
            reason: "Blood provide supplies service".into(),
            relation_scope: "file".into(),
            resolution: "exact".into(),
            target_kind: "symbol".into(),
            evidence: vec![Evidence::new("provide", &file.path, line, line, detail)],
            provenance: "EXTRACTED".into(),
            ..Default::default()
        });
    }

    fn flush(&mut self, emit: &mut dyn FnMut(Relation)) {
        for rel in self.pending_rels.drain(..) {
            emit(rel);
        }
    }
}

struct BloodIndex<'a> {
    inv: &'a Inventory,
    files: Vec<(usize, &'a File, &'a Facts)>,
    file_to_pkg: HashMap<usize, String>,
    is_test_file: HashMap<usize, bool>,
    pkgs: BTreeMap<String, PkgInfo>,
    std_pkgs: BTreeSet<String>,
    /// Transitive closure of deps (without test_deps) per package.
    trans_deps: HashMap<String, HashSet<String>>,
    /// Transitive closure of deps + test_deps per package.
    trans_test_deps: HashMap<String, HashSet<String>>,
    /// `(file_idx, decl_idx) -> sym_idx` in `inv.files[file_idx].symbols`.
    decl_to_sym: HashMap<(usize, usize), usize>,
    /// `(pkg_dir, full_key) -> Vec<DeclRef>`.
    by_pkg_full: HashMap<(String, String), Vec<DeclRef>>,
    /// `(file_idx, full_key) -> Vec<DeclRef>`.
    by_file_full: HashMap<(usize, String), Vec<DeclRef>>,
    /// `(pkg_dir, bind_ns, leaf) -> Vec<DeclRef>` for bare same-ns lookup.
    by_pkg_ns_leaf: HashMap<(String, String, String), Vec<DeclRef>>,
    /// `(pkg_dir, leaf) -> Vec<DeclRef>` for root/leaf lookup.
    by_pkg_leaf: HashMap<(String, String), Vec<DeclRef>>,
    /// `(pkg_dir, owner_full_key, member_leaf) -> Vec<DeclRef>` for companion methods / fields / variants / ops.
    by_owner_member: HashMap<(String, String, String), Vec<DeclRef>>,
    /// `(pkg_dir, full_key)` for namespaces.
    namespaces: HashSet<(String, String)>,
    /// `impl_decl`: `(trait_ref, for_type_ref)` records.
    impls: Vec<ImplRecord>,
    /// `impl` methods indexed by `(for_type_pkg, for_type_key, method_name)`.
    impl_methods_by_type: HashMap<(String, String, String), Vec<DeclRef>>,
    /// `trait_decl_id -> Vec<DeclRef>` of trait method declarations.
    trait_methods: HashMap<DeclId, Vec<DeclRef>>,
    /// `service_decl_id -> Vec<DeclRef>` of service op declarations.
    service_ops: HashMap<DeclId, Vec<DeclRef>>,
    /// `layer_decl_id -> Vec<DeclRef>` of layer op declarations.
    layer_ops: HashMap<DeclId, Vec<DeclRef>>,
    /// `struct_decl_id -> Vec<DeclRef>` of field declarations.
    struct_fields: HashMap<DeclId, Vec<DeclRef>>,
    /// `@prelude` short name -> resolved DeclRefs in `std`.
    prelude: HashMap<String, Vec<DeclRef>>,
    test_sym_ids: HashSet<String>,
}

struct ImplRecord {
    dref: DeclRef,
    trait_ref: Option<DeclRef>,
    trait_key: Option<String>,
    for_type_key: String,
    methods: Vec<DeclRef>,
}

impl<'a> BloodIndex<'a> {
    fn decl(&self, r: DeclRef) -> &'a DeclInfo {
        &self.files[r.facts_idx].2.decls[r.decl_idx]
    }

    fn file(&self, r: DeclRef) -> &'a File {
        &self.inv.files[r.file_idx]
    }

    fn sym(&self, r: DeclRef) -> &'a Symbol {
        &self.inv.files[r.file_idx].symbols[r.sym_idx]
    }

    fn pkg_of(&self, file_idx: usize) -> &str {
        self.file_to_pkg.get(&file_idx).map_or("", String::as_str)
    }

    fn is_in_test_file(&self, file_idx: usize) -> bool {
        self.is_test_file.get(&file_idx).copied().unwrap_or(false)
    }

    fn build(inv: &'a Inventory, emitter: &mut BloodEmitter) -> Self {
        let mut files = Vec::new();
        for (i, f) in inv.files.iter().enumerate() {
            if f.skip || f.language != "Blood" {
                continue;
            }
            if let Some(facts) = f.blood.as_deref() {
                files.push((i, f, facts));
            }
        }
        let mut idx = Self {
            inv,
            files,
            file_to_pkg: HashMap::new(),
            is_test_file: HashMap::new(),
            pkgs: BTreeMap::new(),
            std_pkgs: BTreeSet::new(),
            trans_deps: HashMap::new(),
            trans_test_deps: HashMap::new(),
            decl_to_sym: HashMap::new(),
            by_pkg_full: HashMap::new(),
            by_file_full: HashMap::new(),
            by_pkg_ns_leaf: HashMap::new(),
            by_pkg_leaf: HashMap::new(),
            by_owner_member: HashMap::new(),
            namespaces: HashSet::new(),
            impls: Vec::new(),
            impl_methods_by_type: HashMap::new(),
            trait_methods: HashMap::new(),
            service_ops: HashMap::new(),
            layer_ops: HashMap::new(),
            struct_fields: HashMap::new(),
            prelude: HashMap::new(),
            test_sym_ids: HashSet::new(),
        };
        if idx.files.is_empty() {
            return idx;
        }
        idx.build_packages_and_imports(emitter);
        idx.index_symbols();
        idx.build_prelude();
        idx.index_impls_and_members();
        idx
    }

    fn build_packages_and_imports(&mut self, emitter: &mut BloodEmitter) {
        // 1. Discover every `package.blood` keyed by normalized directory path.
        let mut pkg_manifest_files: Vec<(usize, String, String)> = Vec::new();
        for &(fi, f, facts) in &self.files {
            if let Some(pm) = facts.package_manifest.as_ref() {
                let dir = norm_dir(&f.path);
                let is_std = dir == "std" || dir.starts_with("std/") || is_std_path(&f.path);
                if is_std {
                    self.std_pkgs.insert(dir.clone());
                }
                self.pkgs.insert(
                    dir.clone(),
                    PkgInfo {
                        name: pm.name.clone(),
                        manifest_file_idx: Some(fi),
                        is_std,
                        deps: BTreeSet::new(),
                        test_deps: BTreeSet::new(),
                    },
                );
                pkg_manifest_files.push((fi, dir, pm.name.clone()));
            }
        }

        // Also map `workspace.blood` -> member `package.blood` files.
        let mut workspace_members: HashMap<String, Vec<String>> = HashMap::new();
        let mut ws_imports: Vec<(&'a File, &'a File, String)> = Vec::new();
        for &(_fi, f, facts) in &self.files {
            let Some(ws) = facts.workspace_manifest.as_ref() else {
                continue;
            };
            let ws_dir = norm_dir(&f.path);
            let mut members = Vec::new();
            for pat in &ws.members {
                let full_pat = join_dir(&ws_dir, pat);
                for (pdir, pinfo) in &self.pkgs {
                    if glob_match_dir(&full_pat, pdir) {
                        members.push(pdir.clone());
                        if let Some(target_fi) = pinfo.manifest_file_idx {
                            let target = &self.inv.files[target_fi];
                            ws_imports.push((f, target, pdir.clone()));
                        }
                    }
                }
            }
            workspace_members.insert(ws_dir, members);
        }
        for (from_f, target_f, pdir) in ws_imports {
            emitter.emit_file_import(
                from_f,
                target_f,
                "blood_workspace_member",
                1,
                &pdir,
                "workspace member package",
            );
        }

        // 2. Assign every Blood file to its deepest enclosing package directory.
        let mut pkg_dirs_sorted: Vec<String> = self.pkgs.keys().cloned().collect();
        pkg_dirs_sorted.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

        for &(fi, f, _) in &self.files {
            let fdir = norm_dir(&f.path);
            let assigned = if is_std_path(&f.path) {
                if let Some(p) = pkg_dirs_sorted.iter().find(|p| {
                    is_ancestor_dir(p, &fdir) && self.pkgs.get(*p).is_some_and(|info| info.is_std)
                }) {
                    p.clone()
                } else {
                    let synth = "std".to_owned();
                    self.std_pkgs.insert(synth.clone());
                    self.pkgs.entry(synth.clone()).or_insert_with(|| PkgInfo {
                        name: "std".to_owned(),
                        manifest_file_idx: None,
                        is_std: true,
                        deps: BTreeSet::new(),
                        test_deps: BTreeSet::new(),
                    });
                    synth
                }
            } else if let Some(p) = pkg_dirs_sorted.iter().find(|p| is_ancestor_dir(p, &fdir)) {
                p.clone()
            } else {
                let synth = String::new();
                self.pkgs.entry(synth.clone()).or_insert_with(|| PkgInfo {
                    name: String::new(),
                    manifest_file_idx: None,
                    is_std: false,
                    deps: BTreeSet::new(),
                    test_deps: BTreeSet::new(),
                });
                synth
            };
            self.file_to_pkg.insert(fi, assigned);
            self.is_test_file.insert(fi, is_blood_test_file(&f.path));
        }

        // 3. Resolve `package.blood` deps / test_deps -> local/workspace packages.
        let mut ws_dirs: Vec<String> = workspace_members.keys().cloned().collect();
        ws_dirs.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

        let mut pkg_edges: Vec<(String, String, bool, usize, String, usize)> = Vec::new();
        for &(fi, ref pdir, _) in &pkg_manifest_files {
            let Some(pm) = self.inv.files[fi]
                .blood
                .as_deref()
                .and_then(|b| b.package_manifest.as_ref())
            else {
                continue;
            };
            let enclosing_ws = ws_dirs.iter().find(|w| is_ancestor_dir(w, pdir));
            for dep in &pm.deps {
                let resolved = if let Some(ref rel) = dep.path_source {
                    let target = join_dir(pdir, rel);
                    self.pkgs.contains_key(&target).then_some(target)
                } else if dep.is_workspace_source || (!dep.is_blood_source && !dep.is_git_source) {
                    let pool = enclosing_ws
                        .and_then(|w| workspace_members.get(w))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let matches: Vec<&String> = pool
                        .iter()
                        .filter(|cand| {
                            cand.as_str() != pdir.as_str()
                                && self.pkgs.get(*cand).is_some_and(|pi| pi.name == dep.name)
                        })
                        .collect();
                    if matches.len() == 1 {
                        Some(matches[0].clone())
                    } else if matches.is_empty() {
                        // Fall back to unique package name anywhere in repo (skip self).
                        let all: Vec<&String> = self
                            .pkgs
                            .iter()
                            .filter(|(d, pi)| d.as_str() != pdir.as_str() && pi.name == dep.name)
                            .map(|(d, _)| d)
                            .collect();
                        (all.len() == 1).then(|| all[0].clone())
                    } else {
                        None
                    }
                } else {
                    // External `.Blood` / `.Git` dependency: only match if uniquely present locally.
                    let all: Vec<&String> = self
                        .pkgs
                        .iter()
                        .filter(|(d, pi)| d.as_str() != pdir.as_str() && pi.name == dep.name)
                        .map(|(d, _)| d)
                        .collect();
                    (all.len() == 1).then(|| all[0].clone())
                };
                if let Some(target_dir) = resolved {
                    pkg_edges.push((
                        pdir.clone(),
                        target_dir,
                        dep.is_test,
                        fi,
                        dep.name.clone(),
                        dep.line,
                    ));
                }
            }
        }

        for (from_dir, to_dir, is_test, fi, dep_name, line) in pkg_edges {
            if let Some(pinfo) = self.pkgs.get_mut(&from_dir) {
                if is_test {
                    pinfo.test_deps.insert(to_dir.clone());
                } else {
                    pinfo.deps.insert(to_dir.clone());
                }
            }
            if let Some(target_fi) = self.pkgs.get(&to_dir).and_then(|p| p.manifest_file_idx) {
                let from_file = &self.inv.files[fi];
                let to_file = &self.inv.files[target_fi];
                let reason = if is_test {
                    "package test dependency"
                } else {
                    "package dependency"
                };
                emitter.emit_file_import(from_file, to_file, "blood_dep", line, &dep_name, reason);
            }
        }

        // 4. Precompute transitive closures (with and without test_deps).
        let all_dirs: Vec<String> = self.pkgs.keys().cloned().collect();
        for dir in &all_dirs {
            self.trans_deps
                .insert(dir.clone(), self.closure(dir, false));
            self.trans_test_deps
                .insert(dir.clone(), self.closure(dir, true));
        }
    }

    fn closure(&self, start: &str, include_test: bool) -> HashSet<String> {
        let mut visited = HashSet::new();
        let mut stack = vec![start.to_owned()];
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            let Some(pinfo) = self.pkgs.get(&cur) else {
                continue;
            };
            for d in &pinfo.deps {
                if !visited.contains(d) {
                    stack.push(d.clone());
                }
            }
            if include_test {
                for d in &pinfo.test_deps {
                    if !visited.contains(d) {
                        stack.push(d.clone());
                    }
                }
            }
            if !pinfo.is_std {
                for s in &self.std_pkgs {
                    if !visited.contains(s) {
                        stack.push(s.clone());
                    }
                }
            }
        }
        visited
    }

    fn direct_visible_pkgs(&self, pkg_dir: &str, in_test: bool) -> Vec<String> {
        let Some(pinfo) = self.pkgs.get(pkg_dir) else {
            return vec![pkg_dir.to_owned()];
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |s: &str| {
            if seen.insert(s.to_owned()) {
                out.push(s.to_owned());
            }
        };
        push(pkg_dir);
        for d in &pinfo.deps {
            push(d);
        }
        if in_test {
            for d in &pinfo.test_deps {
                push(d);
            }
        }
        if !pinfo.is_std {
            for s in &self.std_pkgs {
                push(s);
            }
        }
        out
    }

    fn is_pkg_transitively_reachable(
        &self,
        from_pkg: &str,
        target_pkg: &str,
        in_test: bool,
    ) -> bool {
        if from_pkg == target_pkg {
            return true;
        }
        let map = if in_test {
            &self.trans_test_deps
        } else {
            &self.trans_deps
        };
        map.get(from_pkg)
            .is_some_and(|set| set.contains(target_pkg))
    }

    fn index_symbols(&mut self) {
        let entries: Vec<(
            usize,
            usize,
            usize,
            usize,
            String,
            String,
            String,
            String,
            Option<String>,
            DeclKind,
        )> = self
            .files
            .iter()
            .enumerate()
            .flat_map(|(facts_idx, &(fi, f, facts))| {
                let pkg = self.pkg_of(fi).to_owned();
                let mut sym_lookup: HashMap<(usize, &str), usize> = HashMap::new();
                for (si, s) in f.symbols.iter().enumerate() {
                    sym_lookup.insert((s.source_start_byte, s.kind.as_str()), si);
                }
                let mut rows = Vec::new();
                for (di, d) in facts.decls.iter().enumerate() {
                    let kstr = decl_kind_str(d.kind);
                    let Some(&si) = sym_lookup.get(&(d.offset, kstr)) else {
                        continue;
                    };
                    rows.push((
                        facts_idx,
                        fi,
                        di,
                        si,
                        pkg.clone(),
                        d.full_key.clone(),
                        d.bind_ns.clone(),
                        d.leaf.clone(),
                        d.owner_key.clone(),
                        d.kind,
                    ));
                }
                rows
            })
            .collect();

        for (facts_idx, fi, di, si, pkg, full_key, bind_ns, leaf, owner_key, kind) in entries {
            let dref = DeclRef {
                facts_idx,
                file_idx: fi,
                decl_idx: di,
                sym_idx: si,
            };
            self.decl_to_sym.insert((fi, di), si);
            if kind == DeclKind::Test {
                let id = self.inv.files[fi].symbols[si].id.clone();
                self.test_sym_ids.insert(id);
            }
            if kind == DeclKind::Namespace {
                self.namespaces.insert((pkg.clone(), full_key.clone()));
                // Register each dotted prefix too (e.g. `std` for `std.sys`).
                let mut parts = full_key.split('.');
                let mut acc = String::new();
                while let Some(seg) = parts.next() {
                    if !acc.is_empty() {
                        acc.push('.');
                    }
                    acc.push_str(seg);
                    self.namespaces.insert((pkg.clone(), acc.clone()));
                }
                continue;
            }
            if kind == DeclKind::Impl {
                continue;
            }
            let decl = self.decl(dref);
            let is_container_member = decl.parent_offset.is_some();
            if !is_container_member {
                self.by_pkg_full
                    .entry((pkg.clone(), full_key.clone()))
                    .or_default()
                    .push(dref);
                self.by_file_full
                    .entry((fi, full_key.clone()))
                    .or_default()
                    .push(dref);
                if kind != DeclKind::Field && kind != DeclKind::Variant {
                    // A dotted declaration lives in its binding namespace.
                    // Only a caller lexically in that namespace may use its
                    // bare name across files, including private siblings.
                    self.by_pkg_ns_leaf
                        .entry((pkg.clone(), bind_ns, leaf.clone()))
                        .or_default()
                        .push(dref);
                }
                if !decl.is_companion {
                    self.by_pkg_leaf
                        .entry((pkg.clone(), leaf.clone()))
                        .or_default()
                        .push(dref);
                }
            }
            if let Some(ok) = owner_key {
                self.by_owner_member
                    .entry((pkg, ok, leaf))
                    .or_default()
                    .push(dref);
            } else if let Some(po) = decl.parent_offset {
                let facts = self.files[facts_idx].2;
                if let Some(&p_di) = facts.decl_by_offset.get(&po) {
                    let parent_key = facts.decls[p_di].full_key.clone();
                    self.by_owner_member
                        .entry((pkg, parent_key, leaf))
                        .or_default()
                        .push(dref);
                }
            }
        }
    }

    fn build_prelude(&mut self) {
        // Discover non-priv `@prelude` declarations inside `std`.
        let mut prelude_entries: Vec<(String, DeclRef)> = Vec::new();
        for (facts_idx, &(fi, _, facts)) in self.files.iter().enumerate() {
            if !self.std_pkgs.contains(self.pkg_of(fi)) {
                continue;
            }
            for (di, d) in facts.decls.iter().enumerate() {
                if !d.is_prelude || d.is_priv || d.parent_offset.is_some() || d.is_companion {
                    continue;
                }
                if let Some(&si) = self.decl_to_sym.get(&(fi, di)) {
                    prelude_entries.push((
                        d.leaf.clone(),
                        DeclRef {
                            facts_idx,
                            file_idx: fi,
                            decl_idx: di,
                            sym_idx: si,
                        },
                    ));
                }
            }
        }
        for (leaf, dref) in prelude_entries {
            let list = self.prelude.entry(leaf).or_default();
            if !list.contains(&dref) {
                list.push(dref);
            }
        }
    }

    fn index_impls_and_members(&mut self) {
        let mut impl_decls = Vec::new();
        let mut container_members = Vec::new();
        for (facts_idx, &(fi, _, facts)) in self.files.iter().enumerate() {
            for (di, d) in facts.decls.iter().enumerate() {
                if let Some(&si) = self.decl_to_sym.get(&(fi, di)) {
                    let r = DeclRef {
                        facts_idx,
                        file_idx: fi,
                        decl_idx: di,
                        sym_idx: si,
                    };
                    match d.kind {
                        DeclKind::Impl => impl_decls.push(r),
                        DeclKind::Method | DeclKind::Variant | DeclKind::Field => {
                            if let Some(po) = d.parent_offset {
                                container_members.push((facts_idx, fi, po, r));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let mut methods_by_parent: HashMap<(usize, usize), Vec<DeclRef>> = HashMap::new();
        for (facts_idx, fi, po, r) in container_members {
            let kind = self.decl(r).kind;
            let facts = self.files[facts_idx].2;
            let Some(&pdi) = facts.decl_by_offset.get(&po) else {
                continue;
            };
            let parent = &facts.decls[pdi];
            let owner_id: DeclId = (fi, pdi);
            match (parent.kind, kind) {
                (DeclKind::Impl, DeclKind::Method) => {
                    methods_by_parent.entry((fi, po)).or_default().push(r);
                }
                (DeclKind::Trait, DeclKind::Method) => {
                    self.trait_methods.entry(owner_id).or_default().push(r);
                }
                (DeclKind::Service, DeclKind::Method) => {
                    self.service_ops.entry(owner_id).or_default().push(r);
                }
                (DeclKind::Layer, DeclKind::Method) => {
                    self.layer_ops.entry(owner_id).or_default().push(r);
                }
                (DeclKind::Struct, DeclKind::Field) => {
                    self.struct_fields.entry(owner_id).or_default().push(r);
                }
                _ => {}
            }
        }

        for ir in impl_decls {
            let d = self.decl(ir);
            let Some(ft) = d.for_type.as_ref() else {
                continue;
            };
            let in_test = d.is_test || self.is_in_test_file(ir.file_idx);
            let Some(for_target) =
                self.resolve_type_target(ir.file_idx, &d.lex_ns, &d.bind_ns, in_test, ft)
            else {
                continue;
            };
            let for_pkg = match &for_target {
                ResolvedType::Decl { pkg, .. } => pkg.clone(),
                ResolvedType::ScalarNs(_) => String::new(),
            };
            let for_key = for_target.key().to_owned();
            let trait_ref = d.trait_path.as_deref().and_then(|tp| {
                self.resolve_path(
                    ir.file_idx,
                    &d.lex_ns,
                    &d.bind_ns,
                    in_test,
                    tp,
                    is_type_like_decl,
                )
            });
            let trait_key = trait_ref.map(|tr| self.decl(tr).full_key.clone());
            let methods = methods_by_parent
                .remove(&(ir.file_idx, d.offset))
                .unwrap_or_default();
            for &m in &methods {
                let leaf = self.decl(m).leaf.clone();
                self.impl_methods_by_type
                    .entry((for_pkg.clone(), for_key.clone(), leaf))
                    .or_default()
                    .push(m);
            }
            self.impls.push(ImplRecord {
                dref: ir,
                trait_ref,
                trait_key,
                for_type_key: for_key,
                methods,
            });
        }
    }

    fn expand_type_alias(
        &self,
        initial: ResolvedType,
        file_idx: usize,
        in_test: bool,
    ) -> Option<ResolvedType> {
        let mut cur = initial;
        let mut visited: HashSet<(usize, usize)> = HashSet::new();
        for _ in 0..16 {
            let dref = match &cur {
                ResolvedType::Decl { dref, .. } if self.decl(*dref).kind == DeclKind::TypeAlias => {
                    *dref
                }
                _ => return Some(cur),
            };
            if !visited.insert((dref.file_idx, dref.decl_idx)) {
                return None;
            }
            let d = self.decl(dref);
            let Some(rhs) = d.alias_type.as_ref() else {
                return Some(cur);
            };
            if let TypeExpr::Named {
                pkg: None,
                path,
                args,
            } = rhs.peel_view()
            {
                if args.is_empty() && d.type_params.iter().any(|tp| tp == path) {
                    return None;
                }
            }
            let alias_in_test = d.is_test || self.is_in_test_file(dref.file_idx);
            let Some(next) = self.resolve_type_target_step(
                dref.file_idx,
                &d.lex_ns,
                &d.bind_ns,
                alias_in_test,
                rhs,
            ) else {
                return Some(cur);
            };
            if let ResolvedType::Decl { pkg, .. } = &next {
                if !self.is_pkg_transitively_reachable(self.pkg_of(file_idx), pkg, in_test) {
                    return None;
                }
            }
            cur = next;
        }
        if matches!(
            &cur,
            ResolvedType::Decl { dref, .. } if self.decl(*dref).kind == DeclKind::TypeAlias
        ) {
            None
        } else {
            Some(cur)
        }
    }

    fn resolve_type_target(
        &self,
        file_idx: usize,
        lex_ns: &str,
        bind_ns: &str,
        in_test: bool,
        ty: &TypeExpr,
    ) -> Option<ResolvedType> {
        let target = self.resolve_type_target_step(file_idx, lex_ns, bind_ns, in_test, ty)?;
        self.expand_type_alias(target, file_idx, in_test)
    }

    fn resolve_type_target_step(
        &self,
        file_idx: usize,
        lex_ns: &str,
        bind_ns: &str,
        in_test: bool,
        ty: &TypeExpr,
    ) -> Option<ResolvedType> {
        match ty.peel_view() {
            TypeExpr::Named {
                pkg: Some(target_pkg),
                path,
                ..
            } => {
                if !self.is_pkg_transitively_reachable(self.pkg_of(file_idx), target_pkg, in_test) {
                    return None;
                }
                let list = self.by_pkg_full.get(&(target_pkg.clone(), path.clone()))?;
                let mut matches = Vec::new();
                for &r in list {
                    let d = self.decl(r);
                    if is_type_like_decl(d.kind)
                        && (!d.is_priv || r.file_idx == file_idx)
                        && !matches.contains(&r)
                    {
                        matches.push(r);
                    }
                }
                (matches.len() == 1).then(|| {
                    let dref = matches[0];
                    ResolvedType::Decl {
                        dref,
                        pkg: target_pkg.clone(),
                        key: self.decl(dref).full_key.clone(),
                    }
                })
            }
            TypeExpr::Named {
                pkg: None,
                path,
                args,
            } => {
                if let Some(dref) =
                    self.resolve_path(file_idx, lex_ns, bind_ns, in_test, path, is_type_like_decl)
                {
                    let d = self.decl(dref);
                    Some(ResolvedType::Decl {
                        dref,
                        pkg: self.pkg_of(dref.file_idx).to_owned(),
                        key: d.full_key.clone(),
                    })
                } else if path == "buf" && args.len() == 1 {
                    // A written buf<T> is a primitive head in Blood, not a
                    // nominal declaration in the caller's package.
                    Some(ResolvedType::ScalarNs("std.buf".to_owned()))
                } else {
                    prelude_companion_ns(path).map(ResolvedType::ScalarNs)
                }
            }
            TypeExpr::Scalar(s) => prelude_companion_ns(s).map(ResolvedType::ScalarNs),
            TypeExpr::Simd { lane, width } => {
                Some(ResolvedType::ScalarNs(format!("std.simd.{lane}x{width}")))
            }
            TypeExpr::Slice(inner) => match inner.peel_view() {
                TypeExpr::Scalar(s) if s == "u8" => {
                    Some(ResolvedType::ScalarNs("std.bytes".to_owned()))
                }
                _ => Some(ResolvedType::ScalarNs("std.slice".to_owned())),
            },
            // Arrays borrow as slices, including fixed byte arrays. Only
            // the dynamic [u8] slice also has the std.bytes companion.
            TypeExpr::Array(_) => Some(ResolvedType::ScalarNs("std.slice".to_owned())),
            TypeExpr::Dyn(path) => self
                .resolve_path(file_idx, lex_ns, bind_ns, in_test, path, is_type_like_decl)
                .map(|dref| ResolvedType::Decl {
                    dref,
                    pkg: self.pkg_of(dref.file_idx).to_owned(),
                    key: self.decl(dref).full_key.clone(),
                }),
            _ => None,
        }
    }

    fn filter_unique(
        &self,
        candidates: &[DeclRef],
        pred: &dyn Fn(DeclKind) -> bool,
    ) -> Option<DeclRef> {
        let mut out: Vec<DeclRef> = Vec::new();
        for &r in candidates {
            if pred(self.decl(r).kind) && !out.contains(&r) {
                out.push(r);
            }
        }
        (out.len() == 1).then(|| out[0])
    }

    fn lookup_in_pkgs(
        &self,
        pkgs: &[String],
        key: &str,
        file_idx: usize,
        allow_priv_same_file: bool,
        allow_priv_same_pkg: bool,
        pred: &dyn Fn(DeclKind) -> bool,
    ) -> Option<DeclRef> {
        let my_pkg = self.pkg_of(file_idx);
        let mut out: Vec<DeclRef> = Vec::new();
        for p in pkgs {
            if let Some(list) = self.by_pkg_full.get(&(p.clone(), key.to_owned())) {
                for &r in list {
                    let d = self.decl(r);
                    if !pred(d.kind) {
                        continue;
                    }
                    if d.is_priv {
                        let ok = (allow_priv_same_file && r.file_idx == file_idx)
                            || (allow_priv_same_pkg && p == my_pkg);
                        if !ok {
                            continue;
                        }
                    }
                    if !out.contains(&r) {
                        out.push(r);
                    }
                }
            }
        }
        (out.len() == 1).then(|| out[0])
    }

    /// Resolve a bare or dotted path following `compiler/resolve/names.blood`.
    fn resolve_path(
        &self,
        file_idx: usize,
        lex_ns: &str,
        bind_ns: &str,
        in_test: bool,
        raw_path: &str,
        pred: fn(DeclKind) -> bool,
    ) -> Option<DeclRef> {
        self.resolve_path_pred(file_idx, lex_ns, bind_ns, in_test, raw_path, &pred)
    }

    fn resolve_path_direct(
        &self,
        file_idx: usize,
        lex_ns: &str,
        bind_ns: &str,
        in_test: bool,
        raw_path: &str,
        pred: &dyn Fn(DeclKind) -> bool,
    ) -> Option<DeclRef> {
        let path = raw_path.trim();
        if path.is_empty() {
            return None;
        }
        let my_pkg = self.pkg_of(file_idx).to_owned();
        let vis = self.direct_visible_pkgs(&my_pkg, in_test);
        if !path.contains('.') {
            let name = path;
            // 1. Same-file `priv` or `pub` matching `lex_ns.name` (or bare `name`).
            let lex_key = join_ns(lex_ns, name);
            if let Some(list) = self.by_file_full.get(&(file_idx, lex_key.clone())) {
                if let Some(r) = self.filter_unique(list, pred) {
                    return Some(r);
                }
            }
            if !lex_ns.is_empty() {
                if let Some(list) = self.by_file_full.get(&(file_idx, name.to_owned())) {
                    if let Some(r) = self.filter_unique(list, pred) {
                        return Some(r);
                    }
                }
            }
            // 2. Same-package same-namespace bare `priv` or `pub`.
            if let Some(list) =
                self.by_pkg_ns_leaf
                    .get(&(my_pkg.clone(), lex_ns.to_owned(), name.to_owned()))
            {
                let matching: Vec<DeclRef> = list
                    .iter()
                    .copied()
                    .filter(|&r| {
                        let d = self.decl(r);
                        !d.is_companion && d.parent_offset.is_none() && pred(d.kind)
                    })
                    .collect();
                if matching.len() == 1 {
                    return Some(matching[0]);
                }
                if matching.len() > 1 {
                    return None;
                }
            }
            // 3. `lex_ns.name` `pub` in directly visible packages.
            if let Some(r) = self.lookup_in_pkgs(&vis, &lex_key, file_idx, true, false, pred) {
                return Some(r);
            }
            // 4. Distinct `bind_ns.name` `pub` in directly visible packages.
            if bind_ns != lex_ns {
                let bind_key = join_ns(bind_ns, name);
                if let Some(r) = self.lookup_in_pkgs(&vis, &bind_key, file_idx, true, false, pred) {
                    return Some(r);
                }
            }
            // 5. Root `name` `pub` in directly visible packages.
            if !lex_ns.is_empty() {
                if let Some(r) = self.lookup_in_pkgs(&vis, name, file_idx, true, false, pred) {
                    return Some(r);
                }
            }
            // 6. `@prelude` items in `std`.
            if let Some(list) = self.prelude.get(name) {
                if let Some(r) = self.filter_unique(list, pred) {
                    return Some(r);
                }
            }
            // Companion namespace for scalars (`str`, `bool`, `i32`, ...).
            if let Some(cns) = prelude_companion_ns(name) {
                if let Some(r) = self.lookup_in_pkgs(&vis, &cns, file_idx, false, false, pred) {
                    return Some(r);
                }
            }
            return None;
        }

        // Multi-segment (`len >= 2`):
        // `std.*` is ALWAYS absolute.
        let is_std_abs = path.starts_with("std.");
        let mut try_keys: Vec<String> = Vec::new();
        if is_std_abs {
            try_keys.push(path.to_owned());
        } else {
            if !lex_ns.is_empty() {
                try_keys.push(join_ns(lex_ns, path));
            }
            if bind_ns != lex_ns && !bind_ns.is_empty() {
                try_keys.push(join_ns(bind_ns, path));
            }
            try_keys.push(path.to_owned());
        }

        // 1. Qualified `pub` in directly visible packages BEATS same-file qualified `priv`.
        for key in &try_keys {
            if let Some(r) = self.lookup_in_pkgs(&vis, key, file_idx, false, false, pred) {
                return Some(r);
            }
        }
        // 2. Same-file qualified `priv` (never sibling-file `priv`!).
        for key in &try_keys {
            if let Some(list) = self.by_file_full.get(&(file_idx, key.clone())) {
                if let Some(r) = self.filter_unique(list, pred) {
                    return Some(r);
                }
            }
        }
        None
    }

    fn resolve_path_pred(
        &self,
        file_idx: usize,
        lex_ns: &str,
        bind_ns: &str,
        in_test: bool,
        raw_path: &str,
        pred: &dyn Fn(DeclKind) -> bool,
    ) -> Option<DeclRef> {
        let path = raw_path.trim();
        if path.is_empty() {
            return None;
        }
        if let Some(r) = self.resolve_path_direct(file_idx, lex_ns, bind_ns, in_test, path, pred) {
            return Some(r);
        }
        // 3. Longest-head-first (non-recursive): resolve owner prefix directly,
        //    then trailing member/variant/op in `by_owner_member` or scalar companion ns.
        if let Some((owner_path, member)) = path.rsplit_once('.') {
            if let Some(owner_ref) =
                self.resolve_path_direct(file_idx, lex_ns, bind_ns, in_test, owner_path, &|k| {
                    is_type_like_decl(k) || k == DeclKind::Layer
                })
            {
                let owner_pkg = self.pkg_of(owner_ref.file_idx).to_owned();
                let owner_key = self.decl(owner_ref).full_key.clone();
                if let Some(list) =
                    self.by_owner_member
                        .get(&(owner_pkg, owner_key, member.to_owned()))
                {
                    let filtered: Vec<DeclRef> = list
                        .iter()
                        .copied()
                        .filter(|&r| {
                            let d = self.decl(r);
                            let owner_ok = self.is_pkg_visible(file_idx, in_test, r.file_idx);
                            let priv_ok = !d.is_priv || r.file_idx == file_idx;
                            owner_ok && priv_ok && pred(d.kind)
                        })
                        .collect();
                    if filtered.len() == 1 {
                        return Some(filtered[0]);
                    }
                }
            } else if let Some(cns) = prelude_companion_ns(owner_path) {
                let my_pkg = self.pkg_of(file_idx).to_owned();
                let vis = self.direct_visible_pkgs(&my_pkg, in_test);
                let full = format!("{cns}.{member}");
                if let Some(r) = self.lookup_in_pkgs(&vis, &full, file_idx, false, false, pred) {
                    return Some(r);
                }
            }
        }
        None
    }

    fn is_pkg_visible(&self, from_file: usize, in_test: bool, target_file: usize) -> bool {
        let from_pkg = self.pkg_of(from_file);
        let to_pkg = self.pkg_of(target_file);
        if from_pkg == to_pkg {
            return true;
        }
        self.direct_visible_pkgs(from_pkg, in_test)
            .iter()
            .any(|p| p == to_pkg)
    }

    fn is_namespace_prefix(
        &self,
        file_idx: usize,
        lex_ns: &str,
        in_test: bool,
        path: &str,
    ) -> bool {
        let my_pkg = self.pkg_of(file_idx).to_owned();
        let vis = self.direct_visible_pkgs(&my_pkg, in_test);
        for p in &vis {
            if self.namespaces.contains(&(p.clone(), path.to_owned())) {
                return true;
            }
            if !lex_ns.is_empty()
                && self
                    .namespaces
                    .contains(&(p.clone(), join_ns(lex_ns, path)))
            {
                return true;
            }
        }
        false
    }

    fn resolve_all_in_workspace(&self, emitter: &mut BloodEmitter) {
        // 1. Emit declaration-level relations (needs, fails, impl, derive, layer, default_layer, overrides, TESTS markers).
        for (facts_idx, &(fi, _, facts)) in self.files.iter().enumerate() {
            let file_is_test = self.is_in_test_file(fi);
            for di in 0..facts.decls.len() {
                let Some(&si) = self.decl_to_sym.get(&(fi, di)) else {
                    continue;
                };
                let dref = DeclRef {
                    facts_idx,
                    file_idx: fi,
                    decl_idx: di,
                    sym_idx: si,
                };
                let d = self.decl(dref);
                let sym = self.sym(dref);
                let file = self.file(dref);
                let in_test = d.is_test || file_is_test;

                // Self-file `test_scope` marker in both fast and full profiles.
                if d.kind == DeclKind::Test {
                    emitter.emit_rel(Relation {
                        record_type: "relation",
                        from_id: sym.id.clone(),
                        to_id: file.id.clone(),
                        kind: "TESTS".into(),
                        confidence: 1.0,
                        reason: "Blood test declaration".into(),
                        relation_scope: "module".into(),
                        resolution: "exact".into(),
                        target_kind: "file".into(),
                        evidence: vec![Evidence::new(
                            "test_scope",
                            &file.path,
                            d.start_line,
                            d.end_line,
                            &d.leaf,
                        )],
                        provenance: "EXTRACTED".into(),
                        ..Default::default()
                    });
                }

                // `needs { S | B }` -> `RESOURCE_DEPENDS_ON` (fast and full, expanding bundles).
                if !d.needs.is_empty() {
                    for need in &d.needs {
                        let mut visited = HashSet::new();
                        let services = self.expand_needs_target(
                            fi,
                            &d.lex_ns,
                            &d.bind_ns,
                            in_test,
                            need,
                            &mut visited,
                        );
                        for sref in services {
                            let target_sym = self.sym(sref);
                            emitter.emit_rel(Relation {
                                record_type: "relation",
                                from_id: sym.id.clone(),
                                to_id: target_sym.id.clone(),
                                kind: "RESOURCE_DEPENDS_ON".into(),
                                confidence: 1.0,
                                reason: "Blood needs clause service dependency".into(),
                                relation_scope: "file".into(),
                                resolution: "exact".into(),
                                target_kind: "symbol".into(),
                                evidence: vec![Evidence::new(
                                    "needs_clause",
                                    &file.path,
                                    d.start_line,
                                    d.start_line,
                                    need,
                                )],
                                provenance: "EXTRACTED".into(),
                                ..Default::default()
                            });
                        }
                    }
                }

                if !self.inv.full {
                    continue;
                }

                // `fails { E }` -> `USES_TYPE` (`fails_clause`, full only).
                for ftype in &d.fails {
                    if let Some(target) = self.resolve_path(
                        fi,
                        &d.lex_ns,
                        &d.bind_ns,
                        in_test,
                        ftype,
                        is_type_like_decl,
                    ) {
                        let target_sym = self.sym(target);
                        emitter.emit_rel(Relation {
                            record_type: "relation",
                            from_id: sym.id.clone(),
                            to_id: target_sym.id.clone(),
                            kind: "USES_TYPE".into(),
                            confidence: 1.0,
                            reason: "Blood fails clause error type".into(),
                            relation_scope: "file".into(),
                            resolution: "exact".into(),
                            target_kind: "symbol".into(),
                            evidence: vec![Evidence::new(
                                "fails_clause",
                                &file.path,
                                d.start_line,
                                d.start_line,
                                ftype,
                            )],
                            provenance: "EXTRACTED".into(),
                            ..Default::default()
                        });
                    }
                }

                // `layer L: S1, S2` -> `IMPLEMENTS` (`layer`, full only).
                if d.kind == DeclKind::Layer {
                    for sname in &d.layer_services {
                        if let Some(sref) =
                            self.resolve_path(fi, &d.lex_ns, &d.bind_ns, in_test, sname, |k| {
                                k == DeclKind::Service
                            })
                        {
                            let ssym = self.sym(sref);
                            emitter.emit_rel(Relation {
                                record_type: "relation",
                                from_id: sym.id.clone(),
                                to_id: ssym.id.clone(),
                                kind: "IMPLEMENTS".into(),
                                confidence: 1.0,
                                reason: "Blood layer implements service".into(),
                                relation_scope: "file".into(),
                                resolution: "exact".into(),
                                target_kind: "symbol".into(),
                                evidence: vec![Evidence::new(
                                    "layer",
                                    &file.path,
                                    d.start_line,
                                    d.start_line,
                                    sname,
                                )],
                                provenance: "EXTRACTED".into(),
                                ..Default::default()
                            });
                            // Layer ops override only the resolved service's own ops.
                            if let (Some(l_ops), Some(s_ops)) = (
                                self.layer_ops.get(&(dref.file_idx, dref.decl_idx)),
                                self.service_ops.get(&(sref.file_idx, sref.decl_idx)),
                            ) {
                                for &lop in l_ops {
                                    let lleaf = &self.decl(lop).leaf;
                                    for &sop in s_ops {
                                        if &self.decl(sop).leaf == lleaf {
                                            emitter.emit_rel(Relation {
                                                record_type: "relation",
                                                from_id: self.sym(lop).id.clone(),
                                                to_id: self.sym(sop).id.clone(),
                                                kind: "OVERRIDES".into(),
                                                confidence: 1.0,
                                                reason: "Blood layer op overrides service op"
                                                    .into(),
                                                relation_scope: "file".into(),
                                                resolution: "exact".into(),
                                                target_kind: "symbol".into(),
                                                evidence: vec![Evidence::new(
                                                    "layer_op",
                                                    &file.path,
                                                    self.decl(lop).start_line,
                                                    self.decl(lop).start_line,
                                                    lleaf,
                                                )],
                                                provenance: "EXTRACTED".into(),
                                                ..Default::default()
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // `service S default L` -> `L --IMPLEMENTS--> S` (`default_layer`, full only).
                if d.kind == DeclKind::Service {
                    if let Some(ref dl) = d.default_layer {
                        if let Some(lref) =
                            self.resolve_path(fi, &d.lex_ns, &d.bind_ns, in_test, dl, |k| {
                                k == DeclKind::Layer
                            })
                        {
                            emitter.emit_rel(Relation {
                                record_type: "relation",
                                from_id: self.sym(lref).id.clone(),
                                to_id: sym.id.clone(),
                                kind: "IMPLEMENTS".into(),
                                confidence: 1.0,
                                reason: "Blood service default layer".into(),
                                relation_scope: "file".into(),
                                resolution: "exact".into(),
                                target_kind: "symbol".into(),
                                evidence: vec![Evidence::new(
                                    "default_layer",
                                    &file.path,
                                    d.start_line,
                                    d.start_line,
                                    dl,
                                )],
                                provenance: "EXTRACTED".into(),
                                ..Default::default()
                            });
                        }
                    }
                }

                // `@derive(Eq, Ord, Show, Hash, Default)` -> `Type --IMPLEMENTS--> Trait`.
                for drv in &d.derives {
                    if !KNOWN_DERIVES.contains(&drv.as_str()) {
                        continue;
                    }
                    if let Some(tref) =
                        self.resolve_path(fi, &d.lex_ns, &d.bind_ns, in_test, drv, |k| {
                            k == DeclKind::Trait
                        })
                    {
                        emitter.emit_rel(Relation {
                            record_type: "relation",
                            from_id: sym.id.clone(),
                            to_id: self.sym(tref).id.clone(),
                            kind: "IMPLEMENTS".into(),
                            confidence: 1.0,
                            reason: "Blood @derive trait implementation".into(),
                            relation_scope: "file".into(),
                            resolution: "exact".into(),
                            target_kind: "symbol".into(),
                            evidence: vec![Evidence::new(
                                "derive",
                                &file.path,
                                d.start_line,
                                d.start_line,
                                drv,
                            )],
                            provenance: "EXTRACTED".into(),
                            ..Default::default()
                        });
                    }
                }
            }
        }

        // `impl Trait for Type` -> `Type --IMPLEMENTS--> Trait` + `OVERRIDES`.
        if self.inv.full {
            for rec in &self.impls {
                let Some(tkey) = rec.trait_key.as_deref() else {
                    continue;
                };
                let iref = rec.dref;
                let d = self.decl(iref);
                let fi = iref.file_idx;
                let file = self.file(iref);
                let in_test = d.is_test || self.is_in_test_file(fi);
                let tref = d.trait_path.as_deref().and_then(|tp| {
                    self.resolve_path(fi, &d.lex_ns, &d.bind_ns, in_test, tp, |k| {
                        k == DeclKind::Trait
                    })
                });
                let for_ref = d.for_type.as_ref().and_then(|ft| match ft.peel_view() {
                    TypeExpr::Named { path, .. } => self.resolve_path(
                        fi,
                        &d.lex_ns,
                        &d.bind_ns,
                        in_test,
                        path,
                        is_type_like_decl,
                    ),
                    _ => None,
                });
                if let Some(tr) = tref {
                    let from_sym = for_ref
                        .map(|r| self.sym(r))
                        .unwrap_or_else(|| self.sym(iref));
                    emitter.emit_rel(Relation {
                        record_type: "relation",
                        from_id: from_sym.id.clone(),
                        to_id: self.sym(tr).id.clone(),
                        kind: "IMPLEMENTS".into(),
                        confidence: 1.0,
                        reason: "Blood impl Trait for Type".into(),
                        relation_scope: "file".into(),
                        resolution: "exact".into(),
                        target_kind: "symbol".into(),
                        evidence: vec![Evidence::new(
                            "impl_trait",
                            &file.path,
                            d.start_line,
                            d.start_line,
                            &format!("impl {tkey} for {}", rec.for_type_key),
                        )],
                        provenance: "EXTRACTED".into(),
                        ..Default::default()
                    });
                    if let Some(t_methods) = rec
                        .trait_ref
                        .and_then(|t| self.trait_methods.get(&(t.file_idx, t.decl_idx)))
                    {
                        for &mref in &rec.methods {
                            let mleaf = &self.decl(mref).leaf;
                            for &tm in t_methods {
                                if &self.decl(tm).leaf == mleaf {
                                    emitter.emit_rel(Relation {
                                        record_type: "relation",
                                        from_id: self.sym(mref).id.clone(),
                                        to_id: self.sym(tm).id.clone(),
                                        kind: "OVERRIDES".into(),
                                        confidence: 1.0,
                                        reason: "Blood impl method overrides trait method".into(),
                                        relation_scope: "file".into(),
                                        resolution: "exact".into(),
                                        target_kind: "symbol".into(),
                                        evidence: vec![Evidence::new(
                                            "impl_method",
                                            &file.path,
                                            self.decl(mref).start_line,
                                            self.decl(mref).start_line,
                                            mleaf,
                                        )],
                                        provenance: "EXTRACTED".into(),
                                        ..Default::default()
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Walk every extracted syntactic site without cloning facts.
        // Covering TESTS edges are emitted directly in `emit_call`.
        for &(fi, _, facts) in &self.files {
            for site in &facts.sites {
                self.resolve_site(fi, facts, site, emitter);
            }
        }
    }

    fn expand_needs_target(
        &self,
        file_idx: usize,
        lex_ns: &str,
        bind_ns: &str,
        in_test: bool,
        target: &str,
        visited: &mut HashSet<(usize, usize)>,
    ) -> Vec<DeclRef> {
        let mut out = Vec::new();
        let mut stack = vec![(
            file_idx,
            lex_ns.to_owned(),
            bind_ns.to_owned(),
            target.to_owned(),
        )];
        while let Some((cur_fi, cur_lex, cur_bind, cur_target)) = stack.pop() {
            let Some(dref) =
                self.resolve_path(cur_fi, &cur_lex, &cur_bind, in_test, &cur_target, |k| {
                    matches!(k, DeclKind::Service | DeclKind::Bundle | DeclKind::Layer)
                })
            else {
                continue;
            };
            if !visited.insert((dref.file_idx, dref.decl_idx)) {
                continue;
            }
            let d = self.decl(dref);
            match d.kind {
                DeclKind::Service => out.push(dref),
                DeclKind::Layer if !d.layer_services.is_empty() => {
                    for s in &d.layer_services {
                        if let Some(sr) = self.resolve_path(
                            dref.file_idx,
                            &d.lex_ns,
                            &d.bind_ns,
                            in_test,
                            s,
                            |k| k == DeclKind::Service,
                        ) {
                            out.push(sr);
                        }
                    }
                }
                DeclKind::Bundle | DeclKind::Layer => {
                    for item in d.bundle_items.iter().rev() {
                        stack.push((
                            dref.file_idx,
                            d.lex_ns.clone(),
                            d.bind_ns.clone(),
                            item.clone(),
                        ));
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn owner_sym(&self, file_idx: usize, facts: &Facts, owner_offset: usize) -> Option<&'a Symbol> {
        let &di = facts.decl_by_offset.get(&owner_offset)?;
        let &si = self.decl_to_sym.get(&(file_idx, di))?;
        Some(&self.inv.files[file_idx].symbols[si])
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_call_target(
        &self,
        file_idx: usize,
        facts: &Facts,
        local_head: Option<u32>,
        scope: &SiteScope,
        in_test: bool,
        callee: &CallTarget,
    ) -> Option<(DeclRef, bool)> {
        match callee {
            CallTarget::Direct(path) => {
                let segs: Vec<&str> = path.split('.').collect();
                if segs.len() >= 2 && facts.has_local(local_head, segs[0]) {
                    let mut recv = RecvHint::Local(segs[0].to_owned());
                    for &mid in &segs[1..segs.len() - 1] {
                        recv = RecvHint::Field {
                            recv: Box::new(recv),
                            field: mid.to_owned(),
                        };
                    }
                    let mref = self.resolve_method_call(
                        file_idx,
                        facts,
                        local_head,
                        scope,
                        in_test,
                        &recv,
                        segs[segs.len() - 1],
                    )?;
                    Some((mref, true))
                } else if segs.len() == 1 && facts.has_local(local_head, segs[0]) {
                    None
                } else {
                    let dref = self.resolve_path(
                        file_idx,
                        &scope.lex_ns,
                        &scope.bind_ns,
                        in_test,
                        path,
                        is_callable_decl,
                    )?;
                    Some((dref, false))
                }
            }
            CallTarget::Method {
                recv,
                member,
                dotted_path,
            } => {
                let mut direct = None;
                if let Some(dp) = dotted_path.as_deref() {
                    let first = dp.split('.').next().unwrap_or("");
                    let is_local = first == "self" || facts.has_local(local_head, first);
                    if !is_local {
                        direct = self.resolve_path(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            dp,
                            is_callable_decl,
                        );
                    }
                }
                if let Some(dref) = direct {
                    Some((dref, false))
                } else {
                    let mref = self.resolve_method_call(
                        file_idx, facts, local_head, scope, in_test, recv, member,
                    )?;
                    Some((mref, true))
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_catch_variant(
        &self,
        file_idx: usize,
        facts: &Facts,
        scope: &SiteScope,
        in_test: bool,
        callees: &[(CallTarget, Option<u32>)],
        variant: &str,
    ) -> Option<DeclRef> {
        let my_pkg = self.pkg_of(file_idx);
        let mut matches: Vec<DeclRef> = Vec::new();
        for (callee, callee_local_head) in callees {
            let Some((dref, _)) = self.resolve_call_target(
                file_idx,
                facts,
                *callee_local_head,
                scope,
                in_test,
                callee,
            ) else {
                continue;
            };
            let d = self.decl(dref);
            let d_in_test = d.is_test || self.is_in_test_file(dref.file_idx);
            for ft in &d.fails {
                let ft_ty = TypeExpr::Named {
                    pkg: None,
                    path: ft.clone(),
                    args: Vec::new(),
                };
                if let Some(etarget) = self.resolve_type_target(
                    dref.file_idx,
                    &d.lex_ns,
                    &d.bind_ns,
                    d_in_test,
                    &ft_ty,
                ) {
                    if let ResolvedType::Decl { dref: er, pkg, .. } = &etarget {
                        if self.decl(*er).kind == DeclKind::Enum
                            && self.is_pkg_transitively_reachable(my_pkg, pkg, in_test)
                        {
                            if let Some(vref) =
                                self.lookup_member(&etarget, variant, file_idx, |k| {
                                    k == DeclKind::Variant
                                })
                            {
                                if !matches.contains(&vref) {
                                    matches.push(vref);
                                }
                            }
                        }
                    }
                }
            }
        }
        (matches.len() == 1).then(|| matches[0])
    }

    fn resolve_fails_variant(
        &self,
        file_idx: usize,
        scope: &SiteScope,
        in_test: bool,
        variant: &str,
    ) -> Option<DeclRef> {
        let mut matches: Vec<DeclRef> = Vec::new();
        for ft in &scope.fails_types {
            let ft_ty = TypeExpr::Named {
                pkg: None,
                path: ft.clone(),
                args: Vec::new(),
            };
            if let Some(etarget) =
                self.resolve_type_target(file_idx, &scope.lex_ns, &scope.bind_ns, in_test, &ft_ty)
            {
                if let ResolvedType::Decl { dref, .. } = etarget {
                    if self.decl(dref).kind == DeclKind::Enum {
                        if let Some(vref) = self
                            .lookup_member(&etarget, variant, file_idx, |k| k == DeclKind::Variant)
                        {
                            if !matches.contains(&vref) {
                                matches.push(vref);
                            }
                        }
                    }
                }
            }
        }
        (matches.len() == 1).then(|| matches[0])
    }

    fn resolve_site(
        &self,
        file_idx: usize,
        facts: &Facts,
        site: &Site,
        emitter: &mut BloodEmitter,
    ) {
        let Some(owner) = self.owner_sym(file_idx, facts, site.owner_offset) else {
            return;
        };
        let Some(scope) = facts.site_scopes.get(site.scope_idx as usize) else {
            return;
        };
        let owner_id = owner.id.clone();
        let file = &self.inv.files[file_idx];
        let in_test = scope.in_test || self.is_in_test_file(file_idx);

        match &site.kind {
            SiteKind::Call {
                path,
                line,
                expected_type,
                receiverless,
                paren_callee,
            } => {
                if *paren_callee {
                    return;
                }
                if *receiverless {
                    if let Some(exp) = expected_type.as_ref() {
                        if let Some(et) =
                            self.resolve_expected_type(file_idx, facts, site, scope, in_test, exp)
                        {
                            let member = path.strip_prefix('.').unwrap_or(path.as_str());
                            if let Some(target_ty) = self.resolve_type_target(
                                file_idx,
                                &scope.lex_ns,
                                &scope.bind_ns,
                                in_test,
                                &et,
                            ) {
                                if let Some(target) = self
                                    .resolve_method_on_type(file_idx, in_test, &target_ty, member)
                                {
                                    self.emit_call(
                                        emitter,
                                        file_idx,
                                        &owner_id,
                                        target,
                                        file,
                                        *line,
                                        path,
                                        "receiverless dot call",
                                    );
                                }
                            }
                        }
                    }
                    return;
                }

                let segs: Vec<&str> = path.split('.').collect();
                if segs.len() == 1 {
                    // Innermost lexical binder shadows outer names (callable local variable).
                    if facts.has_local(site.local_head, segs[0]) {
                        return;
                    }
                } else if segs.len() >= 2 && facts.has_local(site.local_head, segs[0]) {
                    // Local variable followed by dotted chain: route to receiver-typed method call.
                    let mut recv = RecvHint::Local(segs[0].to_owned());
                    for &mid in &segs[1..segs.len() - 1] {
                        recv = RecvHint::Field {
                            recv: Box::new(recv),
                            field: mid.to_owned(),
                        };
                    }
                    let member = segs[segs.len() - 1];
                    if let Some(target) = self.resolve_method_call(
                        file_idx,
                        facts,
                        site.local_head,
                        scope,
                        in_test,
                        &recv,
                        member,
                    ) {
                        self.emit_call(
                            emitter,
                            file_idx,
                            &owner_id,
                            target,
                            file,
                            *line,
                            path,
                            "local receiver dot call",
                        );
                    }
                    return;
                }

                if let Some(target) = self.resolve_path(
                    file_idx,
                    &scope.lex_ns,
                    &scope.bind_ns,
                    in_test,
                    path,
                    is_callable_decl,
                ) {
                    self.emit_call(
                        emitter,
                        file_idx,
                        &owner_id,
                        target,
                        file,
                        *line,
                        path,
                        "direct or qualified call",
                    );
                }
            }

            SiteKind::MethodCall {
                recv,
                member,
                dotted_path,
                line,
            } => {
                // If receiver is a plain path whose first segment is not a local,
                // try direct/qualified lookup (`std.sys.Clock.now`, `Type.new`, `Enum.Variant`).
                if let Some(dp) = dotted_path.as_deref() {
                    let first = dp.split('.').next().unwrap_or("");
                    let is_local = first == "self" || facts.has_local(site.local_head, first);
                    if !is_local {
                        if let Some(target) = self.resolve_path(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            dp,
                            is_callable_decl,
                        ) {
                            self.emit_call(
                                emitter,
                                file_idx,
                                &owner_id,
                                target,
                                file,
                                *line,
                                dp,
                                "qualified call",
                            );
                            return;
                        }
                        // If the prefix is a namespace, do not fall through to method lookup.
                        if let Some((prefix, _)) = dp.rsplit_once('.') {
                            if self.is_namespace_prefix(file_idx, &scope.lex_ns, in_test, prefix) {
                                return;
                            }
                        }
                    }
                }

                if INTRINSIC_METHODS.contains(&member.as_str()) {
                    return;
                }

                if let Some(target) = self.resolve_method_call(
                    file_idx,
                    facts,
                    site.local_head,
                    scope,
                    in_test,
                    recv,
                    member,
                ) {
                    let detail = dotted_path.as_deref().unwrap_or(member.as_str());
                    self.emit_call(
                        emitter,
                        file_idx,
                        &owner_id,
                        target,
                        file,
                        *line,
                        detail,
                        "receiver method call",
                    );
                }
            }

            SiteKind::Provide {
                service,
                provider,
                is_call,
                line,
            } => {
                // `provide { S = L }` exposes only `S`.
                if let Some(sname) = service.as_deref() {
                    if let Some(sref) = self.resolve_path(
                        file_idx,
                        &scope.lex_ns,
                        &scope.bind_ns,
                        in_test,
                        sname,
                        |k| k == DeclKind::Service,
                    ) {
                        emitter.emit_provide(
                            &owner_id,
                            &self.sym(sref).id,
                            file,
                            *line,
                            &format!("{sname} = {provider}"),
                        );
                    }
                } else {
                    let mut visited = HashSet::new();
                    let mut services = self.expand_needs_target(
                        file_idx,
                        &scope.lex_ns,
                        &scope.bind_ns,
                        in_test,
                        provider,
                        &mut visited,
                    );
                    if services.is_empty() && *is_call {
                        if let Some(fref) = self.resolve_path(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            provider,
                            |k| matches!(k, DeclKind::Function | DeclKind::Method),
                        ) {
                            if let Some(TypeExpr::Named { path, .. }) =
                                self.decl(fref).ret_type.as_ref().map(|rt| rt.peel_view())
                            {
                                let fd = self.decl(fref);
                                let f_in_test = fd.is_test || self.is_in_test_file(fref.file_idx);
                                services = self.expand_needs_target(
                                    fref.file_idx,
                                    &fd.lex_ns,
                                    &fd.bind_ns,
                                    f_in_test,
                                    path,
                                    &mut visited,
                                );
                            }
                        }
                    }
                    for sref in services {
                        emitter.emit_provide(&owner_id, &self.sym(sref).id, file, *line, provider);
                    }
                }
                if *is_call {
                    if let Some(lref) = self.resolve_path(
                        file_idx,
                        &scope.lex_ns,
                        &scope.bind_ns,
                        in_test,
                        provider,
                        |k| matches!(k, DeclKind::Layer | DeclKind::Function | DeclKind::Method),
                    ) {
                        self.emit_call(
                            emitter,
                            file_idx,
                            &owner_id,
                            lref,
                            file,
                            *line,
                            provider,
                            "provide constructor call",
                        );
                    }
                }
            }

            SiteKind::Construct {
                head,
                implicit_variant,
                expected,
                line,
            } if self.inv.full => {
                let target = if head.is_empty() || *implicit_variant {
                    match expected.as_ref() {
                        Some(ExpectedType::FailsClause) if *implicit_variant => {
                            let vname = head.strip_prefix('.').unwrap_or(head);
                            self.resolve_fails_variant(file_idx, scope, in_test, vname)
                        }
                        Some(ExpectedType::CatchBody(callees)) if *implicit_variant => {
                            let vname = head.strip_prefix('.').unwrap_or(head);
                            self.resolve_catch_variant(
                                file_idx, facts, scope, in_test, callees, vname,
                            )
                        }
                        Some(exp) => {
                            let et = self
                                .resolve_expected_type(file_idx, facts, site, scope, in_test, exp);
                            et.and_then(|et| {
                                let ttarget = self.resolve_type_target(
                                    file_idx,
                                    &scope.lex_ns,
                                    &scope.bind_ns,
                                    in_test,
                                    &et,
                                )?;
                                if *implicit_variant {
                                    let vname = head.strip_prefix('.').unwrap_or(head);
                                    self.lookup_member(&ttarget, vname, file_idx, |k| {
                                        k == DeclKind::Variant
                                    })
                                } else {
                                    match ttarget {
                                        ResolvedType::Decl { dref, .. }
                                            if matches!(
                                                self.decl(dref).kind,
                                                DeclKind::Struct | DeclKind::Enum
                                            ) =>
                                        {
                                            Some(dref)
                                        }
                                        _ => None,
                                    }
                                }
                            })
                        }
                        None => None,
                    }
                } else if head == "Self" {
                    scope
                        .self_type
                        .as_ref()
                        .and_then(|st| match st.peel_view() {
                            TypeExpr::Named { path, .. } => self.resolve_path(
                                file_idx,
                                &scope.lex_ns,
                                &scope.bind_ns,
                                in_test,
                                path,
                                |k| matches!(k, DeclKind::Struct | DeclKind::Enum),
                            ),
                            _ => None,
                        })
                } else {
                    self.resolve_path(
                        file_idx,
                        &scope.lex_ns,
                        &scope.bind_ns,
                        in_test,
                        head,
                        |k| matches!(k, DeclKind::Struct | DeclKind::Enum | DeclKind::Variant),
                    )
                };
                if let Some(tref) = target {
                    emitter.emit_rel(Relation {
                        record_type: "relation",
                        from_id: owner_id,
                        to_id: self.sym(tref).id.clone(),
                        kind: "CONSTRUCTS".into(),
                        confidence: 1.0,
                        reason: "Blood struct or variant construction".into(),
                        relation_scope: "file".into(),
                        resolution: "exact".into(),
                        target_kind: "symbol".into(),
                        evidence: vec![Evidence::new("construct", &file.path, *line, *line, head)],
                        provenance: "EXTRACTED".into(),
                        ..Default::default()
                    });
                }
            }

            SiteKind::VariantUse {
                owner: vowner,
                variant,
                expected,
                scrutinee,
                in_pattern,
                line,
            } if self.inv.full => {
                let target = if let Some(ow) = vowner.as_deref() {
                    let first = ow.split('.').next().unwrap_or("");
                    if !*in_pattern && (first == "self" || facts.has_local(site.local_head, first))
                    {
                        None
                    } else {
                        let full = format!("{ow}.{variant}");
                        self.resolve_path(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            &full,
                            |k| k == DeclKind::Variant,
                        )
                    }
                } else if matches!(expected, Some(ExpectedType::FailsClause)) {
                    // Only `fail` sites carry `ExpectedType::FailsClause`.
                    self.resolve_fails_variant(file_idx, scope, in_test, variant)
                } else if let Some(ExpectedType::CatchBody(callees)) = expected.as_ref() {
                    // `catch` patterns derive expectations from the `try` body's callees.
                    self.resolve_catch_variant(file_idx, facts, scope, in_test, callees, variant)
                } else {
                    // Contextual implicit variant `.Variant`: require unambiguous expected type.
                    let exp_ty = expected
                        .as_ref()
                        .and_then(|exp| {
                            self.resolve_expected_type(file_idx, facts, site, scope, in_test, exp)
                        })
                        .or_else(|| {
                            scrutinee.as_ref().and_then(|s| {
                                self.infer_recv_type(
                                    file_idx,
                                    facts,
                                    site.local_head,
                                    scope,
                                    in_test,
                                    s,
                                    0,
                                )
                            })
                        });
                    if let Some(et) = exp_ty {
                        self.resolve_type_target(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            &et,
                        )
                        .and_then(|ttarget| {
                            self.lookup_member(&ttarget, variant, file_idx, |k| {
                                k == DeclKind::Variant
                            })
                        })
                    } else {
                        None
                    }
                };
                if let Some(vref) = target {
                    emitter.emit_rel(Relation {
                        record_type: "relation",
                        from_id: owner_id,
                        to_id: self.sym(vref).id.clone(),
                        kind: "USES_TYPE".into(),
                        confidence: 1.0,
                        reason: "Blood enum variant reference".into(),
                        relation_scope: "file".into(),
                        resolution: "exact".into(),
                        target_kind: "symbol".into(),
                        evidence: vec![Evidence::new(
                            "variant",
                            &file.path,
                            *line,
                            *line,
                            &format!(".{variant}"),
                        )],
                        provenance: "EXTRACTED".into(),
                        ..Default::default()
                    });
                }
            }

            SiteKind::ParamType { ty, line } if self.inv.full => {
                self.emit_type_refs(
                    emitter,
                    file_idx,
                    scope,
                    in_test,
                    &owner_id,
                    ty,
                    "PARAM_TYPE",
                    "param",
                    *line,
                );
            }
            SiteKind::ReturnType { ty, line } if self.inv.full => {
                self.emit_type_refs(
                    emitter,
                    file_idx,
                    scope,
                    in_test,
                    &owner_id,
                    ty,
                    "RETURNS_TYPE",
                    "return",
                    *line,
                );
            }
            SiteKind::TypeUse {
                ty,
                evidence_kind,
                line,
            } if self.inv.full => {
                self.emit_type_refs(
                    emitter,
                    file_idx,
                    scope,
                    in_test,
                    &owner_id,
                    ty,
                    "USES_TYPE",
                    evidence_kind,
                    *line,
                );
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_type_refs(
        &self,
        emitter: &mut BloodEmitter,
        file_idx: usize,
        scope: &SiteScope,
        in_test: bool,
        owner_id: &str,
        ty: &TypeExpr,
        rel_kind: &str,
        ev_kind: &str,
        line: usize,
    ) {
        let mut names = Vec::new();
        ty.collect_named(&mut names);
        let file = &self.inv.files[file_idx];
        for name in names {
            if name == "Self" || scope.type_params.iter().any(|(tp, _)| tp == &name) {
                continue;
            }
            if let Some(tref) = self.resolve_path(
                file_idx,
                &scope.lex_ns,
                &scope.bind_ns,
                in_test,
                &name,
                is_type_like_decl,
            ) {
                emitter.emit_rel(Relation {
                    record_type: "relation",
                    from_id: owner_id.to_owned(),
                    to_id: self.sym(tref).id.clone(),
                    kind: rel_kind.into(),
                    confidence: 1.0,
                    reason: format!("Blood {ev_kind} type reference"),
                    relation_scope: "file".into(),
                    resolution: "exact".into(),
                    target_kind: "symbol".into(),
                    evidence: vec![Evidence::new(ev_kind, &file.path, line, line, &name)],
                    provenance: "EXTRACTED".into(),
                    ..Default::default()
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_method_call(
        &self,
        file_idx: usize,
        facts: &Facts,
        local_head: Option<u32>,
        scope: &SiteScope,
        in_test: bool,
        recv: &RecvHint,
        member: &str,
    ) -> Option<DeclRef> {
        self.resolve_method_call_depth(file_idx, facts, local_head, scope, in_test, recv, member, 0)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_method_call_depth(
        &self,
        file_idx: usize,
        facts: &Facts,
        local_head: Option<u32>,
        scope: &SiteScope,
        in_test: bool,
        recv: &RecvHint,
        member: &str,
        depth: usize,
    ) -> Option<DeclRef> {
        if depth > 6 {
            return None;
        }
        let recv_ty =
            self.infer_recv_type(file_idx, facts, local_head, scope, in_test, recv, depth + 1)?;
        let peeled = recv_ty.peel_view();
        // Generic type parameter with a single unparameterized trait bound: `T: Trait` -> `T.op()`.
        if let TypeExpr::Named {
            pkg: None,
            path,
            args,
        } = peeled
        {
            if args.is_empty() {
                if let Some((_, bounds)) = scope.type_params.iter().find(|(n, _)| n == path) {
                    if bounds.len() == 1 {
                        if let Some(tref) = self.resolve_path(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            &bounds[0],
                            |k| k == DeclKind::Trait,
                        ) {
                            if let Some(methods) =
                                self.trait_methods.get(&(tref.file_idx, tref.decl_idx))
                            {
                                let matches: Vec<DeclRef> = methods
                                    .iter()
                                    .copied()
                                    .filter(|&m| self.decl(m).leaf == member)
                                    .collect();
                                if matches.len() == 1 {
                                    return Some(matches[0]);
                                }
                            }
                        }
                    }
                    return None;
                }
            }
        }
        // Keep `Box<T>` nominal (do not auto-deref).
        let target = self.resolve_receiver_type_target(file_idx, scope, in_test, peeled)?;
        self.resolve_method_on_type(file_idx, in_test, &target, member)
    }

    fn resolve_expected_type(
        &self,
        file_idx: usize,
        facts: &Facts,
        site: &Site,
        scope: &SiteScope,
        in_test: bool,
        exp: &ExpectedType,
    ) -> Option<TypeExpr> {
        self.resolve_expected_type_depth(file_idx, facts, site, scope, in_test, exp, 0)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_expected_type_depth(
        &self,
        file_idx: usize,
        facts: &Facts,
        site: &Site,
        scope: &SiteScope,
        in_test: bool,
        exp: &ExpectedType,
        depth: usize,
    ) -> Option<TypeExpr> {
        if depth > 6 {
            return None;
        }
        match exp {
            ExpectedType::Type(ty) => Some(substitute_self_type(ty, scope.self_type.as_ref())),
            ExpectedType::FailsClause | ExpectedType::CatchBody(_) => None,
            ExpectedType::FieldInit {
                head,
                parent_expected,
                field,
            } => {
                let owner_ty = if head == "Self" {
                    scope.self_type.clone()?
                } else if !head.is_empty() {
                    TypeExpr::Named {
                        pkg: None,
                        path: head.clone(),
                        args: Vec::new(),
                    }
                } else {
                    self.resolve_expected_type_depth(
                        file_idx,
                        facts,
                        site,
                        scope,
                        in_test,
                        parent_expected.as_deref()?,
                        depth + 1,
                    )?
                };
                self.lookup_field_type(file_idx, scope, in_test, &owner_ty, field)
            }
            ExpectedType::CallArg {
                callee,
                arg_index,
                arg_name,
            } => {
                let (dref, is_receiver_method) = self.resolve_call_target(
                    file_idx,
                    facts,
                    site.local_head,
                    scope,
                    in_test,
                    callee,
                )?;
                let d = self.decl(dref);
                // A named variant payload is not a positional call signature.
                if d.kind == DeclKind::Variant {
                    return None;
                }
                let pt = if let Some(name) = arg_name.as_deref() {
                    d.params
                        .iter()
                        .find(|(pn, _)| pn == name)
                        .map(|(_, pt)| pt)?
                } else {
                    let is_service_or_layer_op = d.parent_offset.is_some_and(|po| {
                        let dfacts = self.files[dref.facts_idx].2;
                        dfacts.decl_by_offset.get(&po).is_some_and(|&pdi| {
                            matches!(dfacts.decls[pdi].kind, DeclKind::Service | DeclKind::Layer)
                        })
                    });
                    let skip_recv = is_receiver_method
                        && (!is_service_or_layer_op
                            || d.params.first().is_some_and(|(n, _)| n == "self"));
                    let idx = if skip_recv {
                        arg_index.saturating_add(1)
                    } else {
                        *arg_index
                    };
                    &d.params.get(idx)?.1
                };
                if matches!(pt, TypeExpr::Unknown) {
                    return None;
                }
                Some(self.canonicalize_type_in_decl(dref, pt))
            }
        }
    }

    fn resolve_receiver_type_target(
        &self,
        file_idx: usize,
        scope: &SiteScope,
        in_test: bool,
        ty: &TypeExpr,
    ) -> Option<ResolvedType> {
        let substituted = substitute_self_type(ty, scope.self_type.as_ref());
        let peeled = substituted.peel_view();
        self.resolve_type_target(file_idx, &scope.lex_ns, &scope.bind_ns, in_test, peeled)
            .or_else(|| {
                // Canonical type keys returned by direct-dep functions/fields may live
                // in a transitively reachable package (receiver-home rule).
                // Only run this fallback for unpinned names so a package-pinned type
                // never falls back to another package when unreachable or ambiguous.
                if let TypeExpr::Named {
                    pkg: None, path, ..
                } = peeled
                {
                    let my_pkg = self.pkg_of(file_idx);
                    let mut matches = Vec::new();
                    for pdir in self.pkgs.keys() {
                        if !self.is_pkg_transitively_reachable(my_pkg, pdir, in_test) {
                            continue;
                        }
                        if let Some(list) = self.by_pkg_full.get(&(pdir.clone(), path.clone())) {
                            for &r in list {
                                if is_type_like_decl(self.decl(r).kind)
                                    && !self.decl(r).is_priv
                                    && !matches.contains(&r)
                                {
                                    matches.push(r);
                                }
                            }
                        }
                    }
                    if matches.len() == 1 {
                        let dref = matches[0];
                        let resolved = ResolvedType::Decl {
                            dref,
                            pkg: self.pkg_of(dref.file_idx).to_owned(),
                            key: self.decl(dref).full_key.clone(),
                        };
                        return self.expand_type_alias(resolved, file_idx, in_test);
                    }
                }
                None
            })
    }

    fn resolve_method_on_type(
        &self,
        file_idx: usize,
        in_test: bool,
        target: &ResolvedType,
        member: &str,
    ) -> Option<DeclRef> {
        let my_pkg = self.pkg_of(file_idx).to_owned();
        let type_key = target.key();
        // Tier 1: exact companion method `T.m` (or service op / trait method).
        // Visible in direct packages or receiver type's home package if transitively reachable.
        let visible_method = |r: DeclRef| -> bool {
            let d = self.decl(r);
            if d.is_priv && r.file_idx != file_idx {
                return false;
            }
            let rpkg = self.pkg_of(r.file_idx);
            self.is_pkg_visible(file_idx, in_test, r.file_idx)
                || self.is_pkg_transitively_reachable(&my_pkg, rpkg, in_test)
        };

        let mut tier1: Vec<DeclRef> = Vec::new();
        if let ResolvedType::Decl { pkg, key, .. } = target {
            if let Some(list) =
                self.by_owner_member
                    .get(&(pkg.clone(), key.clone(), member.to_owned()))
            {
                for &r in list {
                    if matches!(self.decl(r).kind, DeclKind::Method | DeclKind::Function)
                        && visible_method(r)
                        && !tier1.contains(&r)
                    {
                        tier1.push(r);
                    }
                }
            }
        }
        // Namespace-companion functions (`std.bytes.byte_len`, `std.slice.slice_len`,
        // `std.text.*`, `std.<scalar>.*`).
        let full_key = format!("{type_key}.{member}");
        // compiler/check/call/dot.blood accepts both byte-specific and
        // generic slice companions for [u8]. Consider them in the same
        // tier so collisions stay ambiguous instead of guessing.
        let slice_key = matches!(target, ResolvedType::ScalarNs(k) if k == "std.bytes")
            .then(|| format!("std.slice.{member}"));
        for pdir in self.pkgs.keys() {
            if let ResolvedType::Decl { pkg, .. } = target {
                if pdir != pkg {
                    continue;
                }
            }
            if !self.is_pkg_transitively_reachable(&my_pkg, pdir, in_test) {
                continue;
            }
            for key in std::iter::once(&full_key).chain(slice_key.iter()) {
                let Some(list) = self.by_pkg_full.get(&(pdir.clone(), key.clone())) else {
                    continue;
                };
                for &r in list {
                    if matches!(self.decl(r).kind, DeclKind::Method | DeclKind::Function)
                        && visible_method(r)
                        && !tier1.contains(&r)
                    {
                        tier1.push(r);
                    }
                }
            }
        }
        if tier1.len() == 1 {
            return Some(tier1[0]);
        }
        if tier1.len() > 1 {
            return None; // ambiguous tie -> fail closed
        }

        // Tier 2: trait-namespace helper (when `target` is a trait).
        if let ResolvedType::Decl { dref, .. } = target {
            if let Some(t_methods) = self.trait_methods.get(&(dref.file_idx, dref.decl_idx)) {
                let tier2: Vec<DeclRef> = t_methods
                    .iter()
                    .copied()
                    .filter(|&r| self.decl(r).leaf == member && visible_method(r))
                    .collect();
                if tier2.len() == 1 {
                    return Some(tier2[0]);
                }
                if tier2.len() > 1 {
                    return None;
                }
            }
        }

        // Tier 3: proven `impl Trait for T` method (visible directly or via transitive receiver home).
        let target_pkg = match target {
            ResolvedType::Decl { pkg, .. } => pkg.as_str(),
            ResolvedType::ScalarNs(_) => "",
        };
        if let Some(impl_list) = self.impl_methods_by_type.get(&(
            target_pkg.to_owned(),
            type_key.to_owned(),
            member.to_owned(),
        )) {
            let tier3: Vec<DeclRef> = impl_list
                .iter()
                .copied()
                .filter(|&r| visible_method(r))
                .collect();
            if tier3.len() == 1 {
                return Some(tier3[0]);
            }
            // Ties -> fail closed (no edge).
        }
        None
    }

    fn lookup_member<F>(
        &self,
        owner: &ResolvedType,
        member: &str,
        file_idx: usize,
        pred: F,
    ) -> Option<DeclRef>
    where
        F: Fn(DeclKind) -> bool,
    {
        let ResolvedType::Decl { pkg, key, .. } = owner else {
            return None;
        };
        let list = self
            .by_owner_member
            .get(&(pkg.clone(), key.clone(), member.to_owned()))?;
        let matches: Vec<DeclRef> = list
            .iter()
            .copied()
            .filter(|&r| {
                let d = self.decl(r);
                (!d.is_priv || r.file_idx == file_idx) && pred(d.kind)
            })
            .collect();
        (matches.len() == 1).then(|| matches[0])
    }

    fn self_type_for_decl(&self, dref: DeclRef, in_test: bool) -> Option<(String, String)> {
        let d = self.decl(dref);
        if let Some(ref ok) = d.owner_key {
            if let Some(r) = self.resolve_path(
                dref.file_idx,
                &d.lex_ns,
                &d.bind_ns,
                in_test,
                ok,
                is_type_like_decl,
            ) {
                return Some((
                    self.pkg_of(r.file_idx).to_owned(),
                    self.decl(r).full_key.clone(),
                ));
            }
            return Some((self.pkg_of(dref.file_idx).to_owned(), ok.clone()));
        }
        let po = d.parent_offset?;
        let facts = self.files[dref.facts_idx].2;
        let &pdi = facts.decl_by_offset.get(&po)?;
        let parent = &facts.decls[pdi];
        match parent.kind {
            DeclKind::Impl => parent.for_type.as_ref().and_then(|ft| {
                match self.resolve_type_target(
                    dref.file_idx,
                    &parent.lex_ns,
                    &parent.bind_ns,
                    in_test,
                    ft,
                )? {
                    ResolvedType::Decl { pkg, key, .. } => Some((pkg, key)),
                    ResolvedType::ScalarNs(_) => None,
                }
            }),
            DeclKind::Struct | DeclKind::Enum | DeclKind::Trait | DeclKind::Service => Some((
                self.pkg_of(dref.file_idx).to_owned(),
                parent.full_key.clone(),
            )),
            _ => None,
        }
    }

    fn canonicalize_type_in_decl(&self, dref: DeclRef, ty: &TypeExpr) -> TypeExpr {
        let d = self.decl(dref);
        let in_test = d.is_test || self.is_in_test_file(dref.file_idx);
        let self_target = self.self_type_for_decl(dref, in_test);
        let self_ref = self_target.as_ref().map(|(p, k)| (p.as_str(), k.as_str()));
        self.canonicalize_type_in_scope(
            dref.file_idx,
            &d.lex_ns,
            &d.bind_ns,
            in_test,
            self_ref,
            &d.type_params,
            ty,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn canonicalize_type_in_scope(
        &self,
        file_idx: usize,
        lex_ns: &str,
        bind_ns: &str,
        in_test: bool,
        self_target: Option<(&str, &str)>,
        type_params: &[String],
        ty: &TypeExpr,
    ) -> TypeExpr {
        match ty {
            TypeExpr::SelfType => match self_target {
                Some((pkg, k)) => TypeExpr::Named {
                    pkg: Some(pkg.to_owned()),
                    path: k.to_owned(),
                    args: Vec::new(),
                },
                None => TypeExpr::SelfType,
            },
            TypeExpr::Named { pkg, path, args } => {
                if pkg.is_none() && args.is_empty() && type_params.iter().any(|tp| tp == path) {
                    return TypeExpr::Unknown;
                }
                let (cpkg, cpath) = if pkg.is_some() {
                    (pkg.clone(), path.clone())
                } else {
                    match self.resolve_path(
                        file_idx,
                        lex_ns,
                        bind_ns,
                        in_test,
                        path,
                        is_type_like_decl,
                    ) {
                        Some(r) => (
                            Some(self.pkg_of(r.file_idx).to_owned()),
                            self.decl(r).full_key.clone(),
                        ),
                        None => (None, path.clone()),
                    }
                };
                let cargs = args
                    .iter()
                    .map(|a| {
                        self.canonicalize_type_in_scope(
                            file_idx,
                            lex_ns,
                            bind_ns,
                            in_test,
                            self_target,
                            type_params,
                            a,
                        )
                    })
                    .collect();
                TypeExpr::Named {
                    pkg: cpkg,
                    path: cpath,
                    args: cargs,
                }
            }
            TypeExpr::View(inner) => TypeExpr::View(Box::new(self.canonicalize_type_in_scope(
                file_idx,
                lex_ns,
                bind_ns,
                in_test,
                self_target,
                type_params,
                inner,
            ))),
            TypeExpr::Slice(inner) => TypeExpr::Slice(Box::new(self.canonicalize_type_in_scope(
                file_idx,
                lex_ns,
                bind_ns,
                in_test,
                self_target,
                type_params,
                inner,
            ))),
            TypeExpr::Array(inner) => TypeExpr::Array(Box::new(self.canonicalize_type_in_scope(
                file_idx,
                lex_ns,
                bind_ns,
                in_test,
                self_target,
                type_params,
                inner,
            ))),
            TypeExpr::Tuple(items) => TypeExpr::Tuple(
                items
                    .iter()
                    .map(|item| {
                        self.canonicalize_type_in_scope(
                            file_idx,
                            lex_ns,
                            bind_ns,
                            in_test,
                            self_target,
                            type_params,
                            item,
                        )
                    })
                    .collect(),
            ),
            TypeExpr::Fn { params, ret } => TypeExpr::Fn {
                params: params
                    .iter()
                    .map(|p| {
                        self.canonicalize_type_in_scope(
                            file_idx,
                            lex_ns,
                            bind_ns,
                            in_test,
                            self_target,
                            type_params,
                            p,
                        )
                    })
                    .collect(),
                ret: ret.as_ref().map(|r| {
                    Box::new(self.canonicalize_type_in_scope(
                        file_idx,
                        lex_ns,
                        bind_ns,
                        in_test,
                        self_target,
                        type_params,
                        r,
                    ))
                }),
            },
            other => other.clone(),
        }
    }

    fn variant_parent_enum_type(&self, dref: DeclRef) -> Option<TypeExpr> {
        let d = self.decl(dref);
        if d.kind != DeclKind::Variant {
            return None;
        }
        let enum_key = d
            .parent_offset
            .and_then(|po| {
                let facts = self.files[dref.facts_idx].2;
                let &pdi = facts.decl_by_offset.get(&po)?;
                let parent = &facts.decls[pdi];
                (parent.kind == DeclKind::Enum).then(|| parent.full_key.clone())
            })
            .or_else(|| d.owner_key.clone())?;
        Some(TypeExpr::Named {
            pkg: Some(self.pkg_of(dref.file_idx).to_owned()),
            path: enum_key,
            args: Vec::new(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_recv_type(
        &self,
        file_idx: usize,
        facts: &Facts,
        local_head: Option<u32>,
        scope: &SiteScope,
        in_test: bool,
        recv: &RecvHint,
        depth: usize,
    ) -> Option<TypeExpr> {
        // A loop over a field of an indexed value and a variant pattern
        // on that field add two projections. Keep method recursion capped
        // separately in resolve_method_call_depth.
        if depth > 8 {
            return None;
        }
        match recv {
            RecvHint::SelfValue | RecvHint::SelfType => scope.self_type.clone(),
            RecvHint::LitType(ty) => Some(ty.clone()),
            RecvHint::Construct(path) => {
                if path == "Self" {
                    scope.self_type.clone()
                } else if let Some(dref) = self.resolve_path(
                    file_idx,
                    &scope.lex_ns,
                    &scope.bind_ns,
                    in_test,
                    path,
                    |k| k == DeclKind::Variant,
                ) {
                    self.variant_parent_enum_type(dref)
                } else {
                    Some(TypeExpr::Named {
                        pkg: None,
                        path: path.clone(),
                        args: Vec::new(),
                    })
                }
            }
            RecvHint::Local(name) => {
                if let Some((env_head, binding)) = facts.find_local_with_env(local_head, name) {
                    if let Some(ref ty) = binding.ty {
                        return Some(substitute_self_type(ty, scope.self_type.as_ref()));
                    }
                    if let Some(ref init) = binding.init {
                        return self.infer_recv_type(
                            file_idx,
                            facts,
                            env_head,
                            scope,
                            in_test,
                            init,
                            depth + 1,
                        );
                    }
                    if let Some(ref scrut) = binding.from_scrutinee {
                        let sty = self.infer_recv_type(
                            file_idx,
                            facts,
                            env_head,
                            scope,
                            in_test,
                            scrut,
                            depth + 1,
                        )?;
                        if let Some(ref fname) = binding.from_field {
                            return self.lookup_field_type(file_idx, scope, in_test, &sty, fname);
                        }
                        return sty.unwrap_result_or_option().cloned();
                    }
                    return None;
                }
                let dref = self.resolve_path(
                    file_idx,
                    &scope.lex_ns,
                    &scope.bind_ns,
                    in_test,
                    name,
                    |k| k == DeclKind::Constant,
                )?;
                self.decl(dref)
                    .const_type
                    .as_ref()
                    .map(|ct| self.canonicalize_type_in_decl(dref, ct))
            }
            RecvHint::Unwrap(inner) => {
                let ty = self.infer_recv_type(
                    file_idx,
                    facts,
                    local_head,
                    scope,
                    in_test,
                    inner,
                    depth + 1,
                )?;
                ty.unwrap_result_or_option().cloned()
            }
            RecvHint::Field { recv: base, field } => {
                if let Some(prefix) = recv_hint_as_path(base) {
                    let first = prefix.split('.').next().unwrap_or("");
                    if first != "self" && !facts.has_local(local_head, first) {
                        let full = format!("{prefix}.{field}");
                        if let Some(dref) = self.resolve_path(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            &full,
                            |k| {
                                is_type_like_decl(k)
                                    || matches!(k, DeclKind::Constant | DeclKind::Variant)
                            },
                        ) {
                            let d = self.decl(dref);
                            if d.kind == DeclKind::Variant {
                                return self.variant_parent_enum_type(dref);
                            }
                            if d.kind == DeclKind::Constant {
                                return d
                                    .const_type
                                    .as_ref()
                                    .map(|ct| self.canonicalize_type_in_decl(dref, ct));
                            }
                            return Some(TypeExpr::Named {
                                pkg: Some(self.pkg_of(dref.file_idx).to_owned()),
                                path: d.full_key.clone(),
                                args: Vec::new(),
                            });
                        }
                    }
                }
                let bty = self.infer_recv_type(
                    file_idx,
                    facts,
                    local_head,
                    scope,
                    in_test,
                    base,
                    depth + 1,
                )?;
                self.lookup_field_type(file_idx, scope, in_test, &bty, field)
            }
            RecvHint::VariantField {
                subject,
                variant,
                field,
            } => {
                let ty = self.infer_recv_type(
                    file_idx,
                    facts,
                    local_head,
                    scope,
                    in_test,
                    subject,
                    depth + 1,
                )?;
                let target = self
                    .resolve_receiver_type_target(file_idx, scope, in_test, &ty)
                    .or_else(|| {
                        // A canonical field type may refer to a private sibling
                        // enum. A shorthand pattern does not spell that qualified
                        // name. Require the bare enum in this namespace to select
                        // exactly the same key and package.
                        let TypeExpr::Named {
                            pkg: Some(pkg),
                            path,
                            ..
                        } = ty.peel_view()
                        else {
                            return None;
                        };
                        if pkg != self.pkg_of(file_idx) {
                            return None;
                        }
                        let leaf = path.rsplit('.').next()?;
                        let dref = self.resolve_path(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            leaf,
                            is_type_like_decl,
                        )?;
                        let d = self.decl(dref);
                        if !d.is_priv || d.full_key != *path || self.pkg_of(dref.file_idx) != pkg {
                            return None;
                        }
                        Some(ResolvedType::Decl {
                            dref,
                            pkg: pkg.clone(),
                            key: path.clone(),
                        })
                    })?;
                let ResolvedType::Decl { dref, .. } = &target else {
                    return None;
                };
                let owner = self.decl(*dref);
                if owner.kind != DeclKind::Enum || !owner.type_params.is_empty() {
                    return None;
                }
                let vr =
                    self.lookup_member(&target, variant, file_idx, |k| k == DeclKind::Variant)?;
                let mut fields = self.decl(vr).params.iter().filter(|(k, _)| k == field);
                let (_, t) = fields.next()?;
                if fields.next().is_some() {
                    return None;
                }
                Some(self.canonicalize_type_in_decl(*dref, t))
            }
            RecvHint::BlockParam {
                callee,
                positional,
                arity,
                index,
            } => {
                if facts.has_local(local_head, callee) {
                    return None;
                }
                let dref = self.resolve_path(
                    file_idx,
                    &scope.lex_ns,
                    &scope.bind_ns,
                    in_test,
                    callee,
                    |k| k == DeclKind::Function,
                )?;
                let d = self.decl(dref);
                if !d.type_params.is_empty() || d.params.len() != positional.saturating_add(1) {
                    return None;
                }
                let TypeExpr::Fn { params, .. } = &d.params.last()?.1 else {
                    return None;
                };
                if params.len() != *arity {
                    return None;
                }
                Some(self.canonicalize_type_in_decl(dref, params.get(*index)?))
            }
            RecvHint::Element(base) => {
                let ty = self.infer_recv_type(
                    file_idx,
                    facts,
                    local_head,
                    scope,
                    in_test,
                    base,
                    depth + 1,
                )?;
                match ty.peel_view() {
                    TypeExpr::Slice(elem) | TypeExpr::Array(elem) => Some((**elem).clone()),
                    TypeExpr::Named { args, .. }
                        if args.len() == 1
                            && matches!(self.resolve_type_target_step(file_idx, &scope.lex_ns, &scope.bind_ns, in_test, &ty),
                            Some(ResolvedType::Decl{key, ..}) if key == "std.Vec") =>
                    {
                        Some(args[0].clone())
                    }
                    _ => None,
                }
            }
            RecvHint::BinaryOp {
                operands,
                compare,
                bitwise,
            } => {
                // scalar_lane_binary unifies vector operands. Comparisons
                // return a boolean lane for each input lane, and bitwise
                // combinations of masks preserve the mask shape.
                let infer = |operand: &RecvHint| {
                    self.infer_recv_type(
                        file_idx,
                        facts,
                        local_head,
                        scope,
                        in_test,
                        operand,
                        depth + 1,
                    )
                };
                // scalar_binary checks an unsuffixed integer in the context
                // of its peer. Only propagate an established integer type,
                // leaving mixed-width promotion and two open operands alone.
                let integer = |ty: &TypeExpr| {
                    matches!(ty.peel_view(), TypeExpr::Scalar(s)
                    if matches!(s.as_str(), "u8"|"u16"|"u32"|"u64"|"i8"|"i16"|"i32"|"i64"))
                };
                let (left, right) = match operands.as_ref() {
                    (RecvHint::OpenInteger, peer) | (peer, RecvHint::OpenInteger) => {
                        let ty = infer(peer)?;
                        return (!compare && integer(&ty)).then(|| ty.peel_view().clone());
                    }
                    (lhs, rhs) => (infer(lhs)?, infer(rhs)?),
                };
                if !compare && integer(&left) && left.peel_view() == right.peel_view() {
                    return Some(left.peel_view().clone());
                }
                if !compare && !bitwise {
                    return None;
                }
                let width = match (left.peel_view(), right.peel_view()) {
                    (TypeExpr::Simd { lane, width }, other)
                        if left.peel_view() == other && (*compare || lane == "bool") =>
                    {
                        width
                    }
                    (TypeExpr::Simd { lane, width }, TypeExpr::Scalar(s))
                    | (TypeExpr::Scalar(s), TypeExpr::Simd { lane, width })
                        if *compare && lane == s && lane != "bool" =>
                    {
                        width
                    }
                    _ => return None,
                };
                Some(TypeExpr::Simd {
                    lane: "bool".to_owned(),
                    width: *width,
                })
            }
            RecvHint::Call { callee }
            | RecvHint::PropagateCall { callee }
            | RecvHint::TryResultCall { callee } => {
                let first = callee.split('.').next().unwrap_or("");
                if first == "self" || facts.has_local(local_head, first) {
                    return None;
                }
                let dref = self.resolve_path(
                    file_idx,
                    &scope.lex_ns,
                    &scope.bind_ns,
                    in_test,
                    callee,
                    is_callable_decl,
                )?;
                let d = self.decl(dref);
                let ret = if d.kind == DeclKind::Variant {
                    self.variant_parent_enum_type(dref)
                } else if d.kind == DeclKind::Struct {
                    Some(TypeExpr::Named {
                        pkg: Some(self.pkg_of(dref.file_idx).to_owned()),
                        path: d.full_key.clone(),
                        args: Vec::new(),
                    })
                } else {
                    d.ret_type
                        .as_ref()
                        .map(|rt| self.canonicalize_type_in_decl(dref, rt))
                }?;
                // A single-failure try has an ordinary Result receiver.
                // With multiple failures .ok() can lower straight to Option,
                // and with no failure the compiler rejects the try.
                if matches!(recv, RecvHint::TryResultCall { .. }) {
                    return (d.fails.len() == 1).then(|| TypeExpr::Named {
                        pkg: None,
                        path: "std.Result".to_owned(),
                        args: vec![ret, TypeExpr::Unknown],
                    });
                }
                // Postfix ? propagates a direct call's failures while
                // retaining a non-enum success type. Keep the ordinary
                // Option/Result unwrap for value-shaped propagation.
                if matches!(recv, RecvHint::PropagateCall { .. })
                    && (d.fails.is_empty()
                        || !matches!(
                            ret.peel_view(),
                            TypeExpr::Scalar(_)
                                | TypeExpr::Slice(_)
                                | TypeExpr::Array(_)
                                | TypeExpr::Simd { .. }
                        ))
                {
                    return ret.unwrap_result_or_option().cloned();
                }
                Some(ret)
            }
            RecvHint::MethodCall { recv: base, member } => {
                if let Some(prefix) = recv_hint_as_path(base) {
                    let first = prefix.split('.').next().unwrap_or("");
                    if first != "self" && !facts.has_local(local_head, first) {
                        let full = format!("{prefix}.{member}");
                        if let Some(dref) = self.resolve_path(
                            file_idx,
                            &scope.lex_ns,
                            &scope.bind_ns,
                            in_test,
                            &full,
                            is_callable_decl,
                        ) {
                            let d = self.decl(dref);
                            if d.kind == DeclKind::Variant {
                                return self.variant_parent_enum_type(dref);
                            }
                            if d.kind == DeclKind::Struct {
                                return Some(TypeExpr::Named {
                                    pkg: Some(self.pkg_of(dref.file_idx).to_owned()),
                                    path: d.full_key.clone(),
                                    args: Vec::new(),
                                });
                            }
                            return d
                                .ret_type
                                .as_ref()
                                .map(|rt| self.canonicalize_type_in_decl(dref, rt));
                        }
                    }
                }
                let mref = self.resolve_method_call_depth(
                    file_idx,
                    facts,
                    local_head,
                    scope,
                    in_test,
                    base,
                    member,
                    depth + 1,
                )?;
                self.decl(mref)
                    .ret_type
                    .as_ref()
                    .map(|rt| self.canonicalize_type_in_decl(mref, rt))
            }
            RecvHint::Unknown | RecvHint::OpenInteger => None,
        }
    }

    fn lookup_field_type(
        &self,
        file_idx: usize,
        scope: &SiteScope,
        in_test: bool,
        base_ty: &TypeExpr,
        field: &str,
    ) -> Option<TypeExpr> {
        let ResolvedType::Decl { dref, .. } =
            self.resolve_receiver_type_target(file_idx, scope, in_test, base_ty)?
        else {
            return None;
        };
        let fields = self.struct_fields.get(&(dref.file_idx, dref.decl_idx))?;
        let matches: Vec<DeclRef> = fields
            .iter()
            .copied()
            .filter(|&r| self.decl(r).leaf == field)
            .collect();
        if matches.len() == 1 {
            let fref = matches[0];
            return self
                .decl(fref)
                .field_type
                .as_ref()
                .map(|ft| self.canonicalize_type_in_decl(fref, ft));
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_call(
        &self,
        emitter: &mut BloodEmitter,
        file_idx: usize,
        from_id: &str,
        target: DeclRef,
        file: &File,
        line: usize,
        detail: &str,
        reason: &str,
    ) {
        let to_sym = self.sym(target);
        let to_id = to_sym.id.clone();
        let resolution = if target.file_idx == file_idx {
            "exact"
        } else {
            "import_resolved"
        };
        let to_is_test = self.decl(target).is_test || self.is_in_test_file(target.file_idx);
        emitter.emit_rel(Relation {
            record_type: "relation",
            from_id: from_id.to_owned(),
            to_id: to_id.clone(),
            kind: "CALLS".into(),
            confidence: 1.0,
            reason: format!("Blood {reason}"),
            relation_scope: "file".into(),
            resolution: resolution.into(),
            target_kind: "symbol".into(),
            evidence: vec![Evidence::new("call", &file.path, line, line, detail)],
            provenance: "EXTRACTED".into(),
            ..Default::default()
        });
        // Emit symbol-to-symbol covering test edge directly in full mode.
        if self.inv.full && self.test_sym_ids.contains(from_id) && !to_is_test {
            emitter.emit_rel(Relation {
                record_type: "relation",
                from_id: from_id.to_owned(),
                to_id,
                kind: "TESTS".into(),
                confidence: 1.0,
                reason: "Blood test calls production symbol".into(),
                relation_scope: "file".into(),
                resolution: resolution.into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new("test_scope", &file.path, line, line, detail)],
                provenance: "EXTRACTED".into(),
                ..Default::default()
            });
        }
    }
}

fn substitute_self_type(ty: &TypeExpr, self_ty: Option<&TypeExpr>) -> TypeExpr {
    match ty {
        TypeExpr::SelfType => self_ty.cloned().unwrap_or(TypeExpr::SelfType),
        TypeExpr::Named { pkg, path, args } => TypeExpr::Named {
            pkg: pkg.clone(),
            path: path.clone(),
            args: args
                .iter()
                .map(|a| substitute_self_type(a, self_ty))
                .collect(),
        },
        TypeExpr::View(inner) => TypeExpr::View(Box::new(substitute_self_type(inner, self_ty))),
        TypeExpr::Slice(inner) => TypeExpr::Slice(Box::new(substitute_self_type(inner, self_ty))),
        TypeExpr::Array(inner) => TypeExpr::Array(Box::new(substitute_self_type(inner, self_ty))),
        TypeExpr::Tuple(items) => TypeExpr::Tuple(
            items
                .iter()
                .map(|item| substitute_self_type(item, self_ty))
                .collect(),
        ),
        TypeExpr::Fn { params, ret } => TypeExpr::Fn {
            params: params
                .iter()
                .map(|p| substitute_self_type(p, self_ty))
                .collect(),
            ret: ret
                .as_ref()
                .map(|r| Box::new(substitute_self_type(r, self_ty))),
        },
        other => other.clone(),
    }
}

fn recv_hint_as_path(recv: &RecvHint) -> Option<String> {
    match recv {
        RecvHint::Local(s) => Some(s.clone()),
        RecvHint::Field { recv, field } => Some(format!("{}.{field}", recv_hint_as_path(recv)?)),
        _ => None,
    }
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    if !inv.files.iter().any(|f| !f.skip && f.language == "Blood") {
        return;
    }
    let mut emitter = BloodEmitter::new();
    let index = BloodIndex::build(inv, &mut emitter);
    index.resolve_all_in_workspace(&mut emitter);
    emitter.flush(emit);
}

#[test]
fn blood_builtin_companions_respect_receiver_shape_and_ambiguity() {
    let src = r#"
namespace std
pub fn std.buf.len<T>(b: buf<T>) -> u64 { 1u64 }
pub fn std.slice.len<T>(s: [T]) -> u64 { 2u64 }
pub fn std.bytes.byte_only(s: [u8]) -> u64 { 3u64 }
pub fn std.bytes.conflict(s: [u8]) -> u64 { 4u64 }
pub fn std.slice.conflict<T>(s: [T]) -> u64 { 5u64 }
pub fn std.simd.boolx16.any(bits: simd<bool, 16>) -> bool { true }
pub fn std.simd.boolx32.any(bits: simd<bool, 32>) -> bool { false }
struct Holder { data: buf<u8> }
fn narrow(bits: simd<bool, 16>) -> bool { bits.any() }
fn wide(bits: simd<bool, 32>) -> bool { bits.any() }
fn wrong_lane(bits: simd<u8, 16>) -> bool { bits.any() }
fn wrong_width(bits: simd<bool, 8>) -> bool { bits.any() }
fn literal_len() -> u64 { b"hello".len() }
fn literal_op() -> u64 { b"hello".byte_only() }
fn buffer(b: buf<u8>) -> u64 { b.len() }
fn stored(h: Holder) -> u64 { h.data.len() }
fn bytes_len(b: [u8]) -> u64 { b.len() }
fn bytes_op(b: [u8]) -> u64 { b.byte_only() }
fn fixed_len(a: [u8; 4]) -> u64 { a.len() }
fn fixed_op(a: [u8; 4]) -> u64 { a.byte_only() }
fn clash(b: [u8]) -> u64 { b.conflict() }
fn other(b: [i32]) -> u64 { b.byte_only() }
"#;
    let (_, edges) = fixture_calls(src);
    for (caller, expected) in [
        ("buffer", "std.buf.len"),
        ("stored", "std.buf.len"),
        ("narrow", "std.simd.boolx16.any"),
        ("wide", "std.simd.boolx32.any"),
        ("literal_len", "std.slice.len"),
        ("bytes_len", "std.slice.len"),
        ("bytes_op", "std.bytes.byte_only"),
        ("fixed_len", "std.slice.len"),
    ] {
        let targets = edges
            .iter()
            .filter(|(a, _)| a.ends_with(&format!(":std.{caller}")))
            .collect::<Vec<_>>();
        assert!(
            matches!(&targets[..], [(_, b)] if b.ends_with(expected)),
            "{caller} {edges:?}"
        );
    }
    for caller in [
        "fixed_op",
        "literal_op",
        "wrong_lane",
        "wrong_width",
        "clash",
        "other",
    ] {
        assert!(
            !edges
                .iter()
                .any(|(a, _)| a.ends_with(&format!(":std.{caller}"))),
            "{caller} {edges:?}"
        );
    }
}

#[cfg(test)]
fn fixture_calls(src: &str) -> (Inventory, Vec<(String, String)>) {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "std/data.blood".into(),
            id: "file:std/data.blood".into(),
            language: "Blood".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut edges = Vec::new();
    resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            edges.push((r.from_id, r.to_id));
        }
    });
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    (inv, edges)
}

#[test]
fn blood_requires_predicate_does_not_swallow_the_function_body() {
    let src = r#"
namespace audit
fn guard(x: u64) -> bool { x > 0 }
fn leaf(x: u64) -> u64 { x }
fn checked(x: u64) -> u64 requires x != 2 && guard(x)
{
    leaf(x)
}
fn other(x: u64) -> u64 requires guard(x) { leaf(x) }
fn shadow(guard: fn(u64) -> bool, x: u64) -> u64 requires guard(x) { leaf(x) }
fn standard(x: u64) -> u64 ensures { r => guard(r) } { leaf(x) }
trait Contract { fn abstract(x: u64) -> u64; }
"#;
    let (inv, edges) = fixture_calls(src);
    for caller in ["checked", "other", "standard"] {
        let sym = inv.files[0]
            .symbols
            .iter()
            .find(|s| s.qualified_name == format!("audit.{caller}"))
            .unwrap();
        assert!(!sym.signature.contains("leaf"), "{}", sym.signature);
        assert!(
            edges
                .iter()
                .any(|(a, b)| a == &sym.id && b.ends_with(":audit.leaf")),
            "{caller} {edges:?}"
        );
    }
    for caller in ["checked", "other", "shadow"] {
        let resolved = edges
            .iter()
            .any(|(a, b)| a.ends_with(&format!(":audit.{caller}")) && b.ends_with(":audit.guard"));
        assert_eq!(resolved, caller != "shadow", "{edges:?}");
    }
    // A declaration without a default implementation has no executable body.
    assert!(
        !edges.iter().any(|(a, _)| a.ends_with(".abstract")),
        "{edges:?}"
    );
}

#[test]
fn blood_quote_only_calls_the_generator_splices() {
    let src = r#"
namespace audit
fn target(n: u64) -> u64 { n }
fn seed(mut b: std.meta.Builder) -> std.meta.Expr { std.meta.uint_lit(mut b, 1u64) }
fn make(mut b: std.meta.Builder) -> std.meta.Expr {
    quote { let seed: u64 = 5; audit.target($(seed(mut b))) }
}
fn quote(n: u64) -> u64 { n }
fn direct(n: u64) -> u64 { target(quote(n)) }
"#;
    let (_, edges) = fixture_calls(src);
    for (caller, callee) in [("make", "seed"), ("direct", "target"), ("direct", "quote")] {
        assert!(
            edges
                .iter()
                .any(|(a, b)| a.ends_with(&format!(":audit.{caller}"))
                    && b.ends_with(&format!(":audit.{callee}"))),
            "{edges:?}"
        );
    }
    assert!(
        !edges
            .iter()
            .any(|(a, b)| a.ends_with(":audit.make") && b.ends_with(":audit.target")),
        "{edges:?}"
    );
}

#[test]
fn blood_mask_operators_require_matching_simd_shapes() {
    let (_, edges) = fixture_calls(
        r#"
namespace std
pub fn std.simd.boolx16.any(bits: simd<bool, 16>) -> bool { true }
pub fn std.simd.boolx32.any(bits: simd<bool, 32>) -> bool { true }
fn compare(a: simd<u8, 16>, b: simd<u8, 16>) -> bool { (a == b).any() }
fn combine(a: simd<bool, 32>, b: simd<bool, 32>) -> bool { ((a | b) & (a ^ b)).any() }
fn mixed(a: simd<bool, 16>, b: simd<bool, 32>) -> bool { (a | b).any() }
fn ordinary(a: u64, b: u64) -> bool { (a == b).any() }
fn mixed_lane(a: simd<u8, 16>, b: simd<i8, 16>) -> bool { (a == b).any() }
"#,
    );
    assert_eq!(edges.len(), 2, "{edges:?}");
    for (caller, callee) in [("compare", "boolx16.any"), ("combine", "boolx32.any")] {
        assert!(
            edges
                .iter()
                .any(|(a, b)| a.ends_with(&format!(":std.{caller}")) && b.ends_with(callee)),
            "{edges:?}"
        );
    }
}

#[test]
fn blood_question_propagates_failures_and_keeps_scalar_result() {
    let (_, edges) = fixture_calls(
        r#"
namespace std
struct Err {}
pub fn std.text.is_empty(s: str) -> bool { false }
fn make() -> str fails { Err } { "x" }
fn plain() -> str { "x" }
fn reader() -> bool fails { Err } { let s = make()?; s.is_empty() }
fn invalid() -> bool { let s = plain()?; s.is_empty() }
fn shadow(make: fn() -> str) -> bool { let s = make()?; s.is_empty() }
"#,
    );
    let callers: Vec<_> = edges
        .iter()
        .filter(|(_, b)| b.ends_with(":std.text.is_empty"))
        .collect();
    assert!(
        matches!(&callers[..], [(a,_)] if a.ends_with(":std.reader")),
        "{edges:?}"
    );
}

#[test]
fn blood_bare_sibling_names_follow_the_binding_namespace() {
    let mut inv = Inventory {
        full: true,
        files: [
            ("decl.blood", "namespace audit\npriv fn audit.inner.target(n: u64) -> u64 { n }\npub fn audit.inner.helper(n: u64) -> u64 { n }"),
            ("sibling.blood", "namespace audit.inner\nfn good(n: u64) -> u64 { target(helper(n)) }\nfn forbidden(n: u64) -> u64 { audit.inner.target(n) }"),
            ("outer.blood", "namespace audit\nfn absent(n: u64) -> u64 { target(helper(n)) }"),
            ("layer.blood", "namespace audit\npub service Handler { fn run(n: u64) -> u64; }\npub layer audit.inner.Live: Handler { fn run(n: u64) -> u64 { helper(n) } }"),
            ("foreign.blood", "namespace audit.other\nfn hidden(n: u64) -> u64 { audit.inner.target(n) }"),
        ].into_iter().map(|(path, src)| File {
            path: path.into(),
            id: format!("file:{path}"),
            language: "Blood".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }).collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut edges = Vec::new();
    resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            edges.push((r.from_id, r.to_id));
        }
    });
    assert_eq!(edges.len(), 3, "{edges:?}");
    assert!(
        edges.iter().any(
            |(a, b)| a.ends_with(":audit.inner.Live.run") && b.ends_with(":audit.inner.helper")
        ),
        "{edges:?}"
    );
    for name in ["helper", "target"] {
        assert!(
            edges.iter().any(|(a, b)| a.ends_with(":audit.inner.good")
                && b.ends_with(&format!(":audit.inner.{name}"))),
            "{edges:?}"
        );
    }
}

#[test]
fn blood_named_mask_operands_require_matching_declared_lanes() {
    let (_, edges) = fixture_calls(
        r#"
namespace std
pub fn std.simd.boolx32.any(bits: simd<bool, 32>) -> bool { false }
pub fn std.simd.u8x32.load(x: simd<u8, 32>) -> simd<u8, 32> { x }
fn splat(x: simd<u8, 32>) -> bool { (std.simd.u8x32.load(x) >= 128u8).any() }
fn wrong(x: simd<u8, 32>) -> bool { (x >= 128u16).any() }
fn loaded(x: simd<u8, 32>) -> bool { (std.simd.u8x32.load(x) != x).any() }
fn mismatch(x: simd<u8, 32>, y: simd<u8, 16>) -> bool { (std.simd.u8x32.load(x) != y).any() }
"#,
    );
    let masks: Vec<_> = edges
        .iter()
        .filter(|(_, to)| to.ends_with("boolx32.any"))
        .collect();
    assert_eq!(masks.len(), 2, "{edges:?}");
    for caller in ["loaded", "splat"] {
        assert!(
            masks
                .iter()
                .any(|(from, _)| from.ends_with(&format!(":std.{caller}"))),
            "{edges:?}"
        );
    }
}

#[test]
fn blood_try_calls_require_one_resolved_failure() {
    let (_, edges) = fixture_calls(
        r#"
namespace std
struct Err {}
struct Other {}
pub enum std.Result<T, E> { Ok { value: T }, Err { error: E } }
pub fn std.Result.ok<T, E>(move r: Result<T, E>) -> bool { true }
fn parse() -> u64 fails { Err } { 1 }
fn plain() -> u64 { 2 }
fn several() -> u64 fails { Err, Other } { 3 }
fn optional() -> bool { (try parse()).ok() }
fn unfailing() -> bool { (try plain()).ok() }
fn many() -> bool { (try several()).ok() }
fn shadow(parse: fn() -> u64) -> bool { (try parse()).ok() }
"#,
    );
    let ok: Vec<_> = edges
        .iter()
        .filter(|(_, to)| to.ends_with("Result.ok"))
        .collect();
    assert!(
        matches!(&ok[..],[(from,_)] if from.ends_with(":std.optional")),
        "{edges:?}"
    );
}

#[test]
fn blood_iteration_and_index_preserve_only_known_element_types() {
    let (_, edges) = fixture_calls(
        r#"
namespace std
pub struct std.Vec<T> { field: T }
struct Other<T> { field: T }
struct Item { title: str }
pub fn std.text.str_width(s: str) -> u64 { 1 }
fn element(xs: [str]) -> u64 { xs[0].str_width() }
fn range(xs: [str]) -> u64 { xs[0..1].str_width() }
fn vector(xs: Vec<str>) -> u64 { xs[0].str_width() }
fn custom(xs: Other<str>) -> u64 { xs[0].str_width() }
fn each(xs: [Item]) { for item in xs { item.title.str_width() } }
fn unknown(xs: Other<str>) { for item in xs { item.str_width() } }
"#,
    );
    let widths: Vec<_> = edges
        .iter()
        .filter(|(_, to)| to.ends_with("text.str_width"))
        .collect();
    assert_eq!(widths.len(), 3, "{edges:?}");
    for caller in ["element", "vector", "each"] {
        assert!(
            widths
                .iter()
                .any(|(from, _)| from.ends_with(&format!(":std.{caller}"))),
            "{edges:?}"
        );
    }
}

#[test]
fn blood_variant_fields_and_block_params_follow_the_selected_signature() {
    let (_, edges) = fixture_calls(
        r#"
namespace std
pub fn std.text.str_width(s: str) -> u64 { 1 }
enum Form { Named { title: str }, Number { title: u64 } }
fn named(f: Form) -> u64 {
    let .Named { title } = f else { return 0 }
    title.str_width()
}
fn number(f: Form) -> u64 {
    let .Number { title } = f else { return 0 }
    title.str_width()
}
fn render(x: u64, callback: (str, u64) -> u64) -> u64 { callback("a", x) }
fn first() -> u64 { render(1) { text, n => text.str_width() } }
fn second() -> u64 { render(1) { text, n => n.str_width() } }
fn shadow(render: u64) -> u64 { render(1) { text, n => text.str_width() } }
fn wrong() -> u64 { render(1) { text => text.str_width() } }
fn explicit() -> u64 { render(1) { text: u64, n => text.str_width() } }
"#,
    );
    let widths: Vec<_> = edges
        .iter()
        .filter(|(_, to)| to.ends_with("text.str_width"))
        .collect();
    assert_eq!(widths.len(), 2, "{edges:?}");
    for caller in ["named", "first"] {
        assert!(
            widths
                .iter()
                .any(|(from, _)| from.ends_with(&format!(":std.{caller}"))),
            "{edges:?}"
        );
    }
}

#[test]
fn blood_private_variant_pattern_requires_visible_sibling_type() {
    let mut inv = Inventory {
        full: true,
        files: [
            ("types.blood", "namespace audit\npriv enum Form { Named { title: str } }\npub struct Arg { priv form: Form }"),
            ("width.blood", "namespace std\npub fn std.text.str_width(s: str) -> u64 { 1 }"),
            ("print.blood", "namespace audit\nfn show(a: Arg) -> u64 { let .Named { title } = a.form else { return 0 }; title.str_width() }"),
            ("foreign.blood", "namespace foreign\npriv enum Form { Named { title: str } }\nfn wrong(a: audit.Arg) -> u64 { let .Named { title } = a.form else { return 0 }; title.str_width() }"),
        ].into_iter().map(|(path, src)| File {
            path: path.into(),
            id: format!("file:{path}"),
            language: "Blood".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }).collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut edges = Vec::new();
    resolve(&inv, &mut |r| {
        if r.kind == "CALLS" && r.to_id.ends_with("text.str_width") {
            edges.push(r.from_id);
        }
    });
    assert!(
        matches!(&edges[..],[from] if from.ends_with(":audit.show")),
        "{edges:?}"
    );
}

#[test]
fn blood_integer_binary_receivers_need_a_concrete_matching_peer() {
    let (_, edges) = fixture_calls(
        r#"
namespace std
pub fn std.u64.to_u32(n: u64) -> u32 { 1 }
fn remainder(bits: u64) -> u32 { (bits % 32).to_u32() }
fn left(bits: u64) -> u32 { (1 + bits).to_u32() }
fn mask(bits: u64) -> u32 { ((bits >> 32) & 4294967295).to_u32() }
fn pair(a: u64, b: u64) -> u32 { (a + b).to_u32() }
fn mixed(a: u64, b: u32) -> u32 { (a + b).to_u32() }
fn open() -> u32 { (1 + 2).to_u32() }
fn compare(n: u64) -> u32 { (n < 2).to_u32() }
fn unknown(n: u64) -> u32 { (n + x).to_u32() }
"#,
    );
    let conversions: Vec<_> = edges
        .iter()
        .filter(|(_, to)| to.ends_with("u64.to_u32"))
        .collect();
    assert_eq!(conversions.len(), 4, "{edges:?}");
    for name in ["remainder", "left", "mask", "pair"] {
        assert!(
            conversions
                .iter()
                .any(|(from, _)| from.ends_with(&format!(":std.{name}"))),
            "{edges:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::blood::parse;

    fn make_inv(files: &[(&str, &str)], full: bool) -> Inventory {
        let mut inv = Inventory {
            full,
            ..Default::default()
        };
        for &(path, src) in files {
            let parsed = parse(path, src.as_bytes());
            let symbols = parsed
                .entities
                .iter()
                .enumerate()
                .map(|(i, e)| Symbol {
                    id: format!("{path}::{}:{i}", e.name),
                    kind: e.kind.clone().into(),
                    name: e.name.clone(),
                    qualified_name: e.name.clone(),
                    file_path: path.into(),
                    start_line: e.start_line,
                    end_line: e.end_line,
                    source_start_byte: e.source_start_byte,
                    source_end_byte: e.source_end_byte,
                    ..Default::default()
                })
                .collect();
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Blood".into(),
                content: src.as_bytes().to_vec(),
                symbols,
                blood: parsed.blood,
                ..Default::default()
            });
        }
        inv
    }

    fn run(files: &[(&str, &str)], full: bool) -> Vec<Relation> {
        let inv = make_inv(files, full);
        let mut out = Vec::new();
        resolve(&inv, &mut |r| out.push(r));
        out
    }

    #[test]
    fn resolves_workspace_and_transitive_receiver_home_only() {
        let ws = r#"Workspace { members: ["pkg_a", "pkg_b", "pkg_c"] }"#;
        let pa = r#"Package { name: "blood", deps: [Dep { name: "b", source: .Path { path: "../pkg_b" } }] }"#;
        let pb = r#"Package { name: "blood", deps: [Dep { name: "c", source: .Path { path: "../pkg_c" } }] }"#;
        let pc = r#"Package { name: "c", deps: [] }"#;
        let c_src = r#"
namespace c
struct Token { val: i32 }
fn Token.read(self: Token) -> i32 { self.val }
fn secret_free() -> i32 { 7 }
"#;
        let b_src = r#"
namespace b
fn make_token() -> c.Token { c.Token { val: 1 } }
"#;
        let a_src = r#"
namespace a
fn use_it() -> i32 {
    let t = b.make_token()
    let _ = c.secret_free()
    t.read()
}
"#;
        let rels = run(
            &[
                ("workspace.blood", ws),
                ("pkg_a/package.blood", pa),
                ("pkg_b/package.blood", pb),
                ("pkg_c/package.blood", pc),
                ("pkg_c/lib.blood", c_src),
                ("pkg_b/lib.blood", b_src),
                ("pkg_a/main.blood", a_src),
            ],
            true,
        );
        let calls: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.contains("use_it"))
            .map(|r| r.to_id.as_str())
            .collect();
        assert!(
            calls.iter().any(|t| t.contains("make_token")),
            "calls: {calls:?}"
        );
        assert!(
            calls.iter().any(|t| t.contains("Token.read")),
            "expected transitive receiver-home call Token.read, got {calls:?}"
        );
        assert!(
            !calls.iter().any(|t| t.contains("secret_free")),
            "transitive free function must NOT resolve: {calls:?}"
        );
    }

    #[test]
    fn expands_bundle_and_restricts_service_eq_layer_provide() {
        let src = r#"
namespace app
service S1 { fn a() -> i32; }
service S2 { fn b() -> i32; }
layer L1: S1 { fn a() -> i32 { 1 } }
layer L2: S1, S2 {
    fn a() -> i32 { 2 }
    fn b() -> i32 { 3 }
}
bundle Core = { L1, L2 }

fn needs_bundle() -> i32 needs { Core } { 0 }
fn provides_one() -> i32 {
    provide { S1 = L2 } {
        0
    }
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let needs: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "RESOURCE_DEPENDS_ON" && r.from_id.contains("needs_bundle"))
            .map(|r| r.to_id.as_str())
            .collect();
        assert!(
            needs.iter().any(|t| t.contains("::app.S1:")),
            "needs: {needs:?}"
        );
        assert!(
            needs.iter().any(|t| t.contains("::app.S2:")),
            "needs: {needs:?}"
        );

        let configs: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "CONFIGURES" && r.from_id.contains("provides_one"))
            .map(|r| r.to_id.as_str())
            .collect();
        assert!(
            configs.iter().any(|t| t.contains("::app.S1:")),
            "configs: {configs:?}"
        );
        assert!(
            !configs.iter().any(|t| t.contains("::app.S2:")),
            "S1 = L2 must expose ONLY S1, got {configs:?}"
        );
    }

    #[test]
    fn tests_fast_emits_only_marker_full_emits_covering() {
        let src = r#"
namespace app
fn prod() -> i32 { 1 }
test "calls prod" {
    let _ = prod()
}
"#;
        let fast = run(&[("app/main.blood", src)], false);
        let fast_tests: Vec<_> = fast.iter().filter(|r| r.kind == "TESTS").collect();
        assert_eq!(fast_tests.len(), 1, "fast TESTS: {fast_tests:?}");
        assert_eq!(fast_tests[0].target_kind, "file");

        let full = run(&[("app/main.blood", src)], true);
        let full_tests: Vec<_> = full.iter().filter(|r| r.kind == "TESTS").collect();
        assert_eq!(full_tests.len(), 2, "full TESTS: {full_tests:?}");
        assert!(full_tests
            .iter()
            .any(|r| r.target_kind == "symbol" && r.to_id.contains("::app.prod:")));
    }

    #[test]
    fn respects_priv_and_paren_field_call() {
        let a = r#"
namespace app
priv fn hidden() -> i32 { 1 }
struct Holder { run: fn() -> i32 }
"#;
        let b = r#"
namespace app
fn caller(h: Holder) -> i32 {
    let _ = app.hidden()
    (h.run)()
}
"#;
        let rels = run(&[("app/a.blood", a), ("app/b.blood", b)], true);
        let calls: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.contains("caller"))
            .collect();
        assert!(
            calls.is_empty(),
            "expected no CALLS for sibling qualified priv or (h.run)(), got {calls:?}"
        );
    }

    #[test]
    fn self_referential_local_method_call_terminates() {
        let src = r#"
namespace app
fn loop_it() -> i32 {
    let x = x.next().next()
    0
}
"#;
        let _ = run(&[("app/selfref.blood", src)], true);
    }

    #[test]
    fn std_qualified_companion_resolves_and_accumulates_evidence() {
        let std_pkg = r#"Package { name: "std", deps: [] }"#;
        let std_bytes = r#"
namespace std
pub struct std.bytes.Bytes {
    len: u64,
}
pub fn std.bytes.Bytes.new() -> std.bytes.Bytes {
    std.bytes.Bytes { len: 0 }
}
"#;
        let app = r#"
namespace app
fn use_bytes() -> u64 {
    let a = std.bytes.Bytes.new()
    let b = std.bytes.Bytes.new()
    let c = std.bytes.Bytes.new()
    a.len + b.len + c.len
}
"#;
        let rels = run(
            &[
                ("std/package.blood", std_pkg),
                ("std/bytes.blood", std_bytes),
                ("app/main.blood", app),
            ],
            true,
        );
        let call = rels
            .iter()
            .find(|r| r.kind == "CALLS" && r.to_id.contains("Bytes.new"))
            .expect("expected std.bytes.Bytes.new() CALLS edge");
        assert_eq!(
            call.evidence.len(),
            3,
            "expected 3 accumulated evidence items, got {:?}",
            call.evidence
        );
    }

    #[test]
    fn glob_match_dir_handles_repeated_doublestars_in_polynomial_time() {
        let pat = format!(
            "{}/nope",
            std::iter::repeat_n("**", 30).collect::<Vec<_>>().join("/")
        );
        assert!(!glob_match_dir(&pat, "a/b/c/d/e/f/g/h/i/j/k"));
        assert!(glob_match_dir("apps/**/core", "apps/x/y/core"));
        assert!(glob_match_dir("apps/**/core", "apps/core"));
        assert!(!glob_match_dir("apps/**/core", "apps/x/other"));
    }

    #[test]
    fn resolves_self_return_type_and_receiverless_call() {
        let src = r#"
namespace app
struct Widget { val: i32 }
fn Widget.make() -> Self { Widget { val: 1 } }
fn Widget.of(v: i32) -> Widget { Widget { val: v } }
fn Widget.pub_m(self: Widget) -> i32 { self.val }

fn caller() -> i32 {
    let w = Widget.make()
    let x: Widget = .of(2)
    w.pub_m() + x.pub_m()
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let calls: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.contains("::app.caller:"))
            .map(|r| r.to_id.as_str())
            .collect();
        assert!(
            calls.iter().any(|t| t.contains("Widget.make")),
            "calls: {calls:?}"
        );
        assert!(
            calls.iter().any(|t| t.contains("Widget.of")),
            "expected receiverless .of(2) to resolve to Widget.of, got {calls:?}"
        );
        assert!(
            calls.iter().any(|t| t.contains("Widget.pub_m")),
            "expected Self-returning make().pub_m() to resolve to Widget.pub_m, got {calls:?}"
        );
    }

    #[test]
    fn call_argument_binds_implicit_enum_variant() {
        let src = r#"
namespace app
enum State { Ready, Busy }
fn consume(s: State) -> i32 { 0 }
fn caller() -> i32 {
    consume(.Ready)
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        assert!(
            rels.iter().any(|r| r.kind == "USES_TYPE"
                && r.from_id.contains("caller")
                && r.to_id.contains("State.Ready")),
            "expected consume(.Ready) to emit USES_TYPE to State.Ready, got {rels:?}"
        );
    }

    #[test]
    fn same_named_services_in_independent_packages_do_not_leak_overrides() {
        let ws = r#"Workspace { members: ["pkg_a", "pkg_b"] }"#;
        let pa = r#"Package { name: "a", deps: [] }"#;
        let pb = r#"Package { name: "b", deps: [] }"#;
        let a_src = r#"
namespace shared
service Store { fn put() -> i32; }
layer MemStore: Store { fn put() -> i32 { 1 } }
"#;
        let b_src = r#"
namespace shared
service Store { fn put() -> i32; }
"#;
        let rels = run(
            &[
                ("workspace.blood", ws),
                ("pkg_a/package.blood", pa),
                ("pkg_b/package.blood", pb),
                ("pkg_a/lib.blood", a_src),
                ("pkg_b/lib.blood", b_src),
            ],
            true,
        );
        let overrides: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "OVERRIDES")
            .map(|r| (r.from_id.as_str(), r.to_id.as_str()))
            .collect();
        assert_eq!(
            overrides.len(),
            1,
            "expected 1 OVERRIDES, got {overrides:?}"
        );
        assert!(
            overrides[0].0.starts_with("pkg_a/") && overrides[0].1.starts_with("pkg_a/"),
            "OVERRIDES leaked across packages: {overrides:?}"
        );
    }

    #[test]
    fn deep_bundle_chain_expands_iteratively_without_stack_overflow() {
        let mut src = String::from("namespace app\nservice S { fn go() -> i32; }\n");
        src.push_str("layer L0: S { fn go() -> i32 { 1 } }\n");
        src.push_str("bundle B0 = { L0 }\n");
        for i in 1..500 {
            src.push_str(&format!("bundle B{i} = {{ B{} }}\n", i - 1));
        }
        src.push_str("fn run() -> i32 needs { B499 } { 0 }\n");
        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let rels = run(&[("app/main.blood", &src)], false);
                assert!(
                    rels.iter().any(|r| r.kind == "RESOURCE_DEPENDS_ON"
                        && r.from_id.contains("run")
                        && r.to_id.contains("::app.S:")),
                    "expected B499 to expand to S"
                );
            })
            .expect("spawn 2 MiB thread");
        handle.join().expect("deep bundle chain panicked");
    }

    #[test]
    fn local_self_and_view_self_params_resolve_companion_methods() {
        let src = r#"
namespace app
struct Widget { v: i32 }
fn Widget.read(self: Self) -> i32 { self.v }
fn Widget.forward(self: Self, other: Self, v: view Self) -> i32 {
    other.read() + v.read()
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let call = rels
            .iter()
            .find(|r| {
                r.kind == "CALLS"
                    && r.from_id.contains("Widget.forward")
                    && r.to_id.contains("Widget.read")
            })
            .expect("expected Widget.forward to CALL Widget.read");
        assert_eq!(
            call.evidence.len(),
            2,
            "expected 2 evidence entries for other.read() and v.read(), got {:?}",
            call.evidence
        );
    }

    #[test]
    fn shadowed_local_does_not_rebind_earlier_alias_type() {
        let src = r#"
namespace app
struct A {}
fn A.run(self: A) -> i32 { 1 }
struct B {}
fn B.run(self: B) -> i32 { 2 }
fn caller() -> i32 {
    let a = A {}
    let b = a
    {
        let a = B {}
        let _ = a
        b.run()
    }
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let calls: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.contains("::app.caller:"))
            .map(|r| r.to_id.as_str())
            .collect();
        assert!(
            calls.iter().any(|t| t.contains("A.run")),
            "expected b.run() to resolve to A.run, got {calls:?}"
        );
        assert!(
            !calls.iter().any(|t| t.contains("B.run")),
            "shadowed local a must not rebind b.run() to B.run, got {calls:?}"
        );
    }

    #[test]
    fn struct_field_initializer_binds_implicit_enum_variant() {
        let src = r#"
namespace app
enum State { Ready, Busy }
struct Holder { state: State }
fn make() -> Holder {
    let _ = Holder { state: .Ready }
    let h: Holder = .{ state: .Busy }
    h
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        assert!(
            rels.iter().any(|r| r.kind == "USES_TYPE"
                && r.from_id.contains("::app.make:")
                && r.to_id.contains("State.Ready")),
            "expected Holder {{ state: .Ready }} to emit USES_TYPE to State.Ready, got {rels:?}"
        );
        assert!(
            rels.iter().any(|r| r.kind == "USES_TYPE"
                && r.from_id.contains("::app.make:")
                && r.to_id.contains("State.Busy")),
            "expected contextual .{{ state: .Busy }} to emit USES_TYPE to State.Busy, got {rels:?}"
        );
    }

    #[test]
    fn root_package_parent_path_dep_does_not_escape_into_repo_package() {
        assert_eq!(norm_rel_path("../core"), "../core");
        assert_eq!(norm_rel_path("a/b/../../core"), "core");
        assert_eq!(norm_rel_path("../../core"), "../../core");
        let root_pkg = r#"Package { name: "root", deps: [Dep { name: "core", source: .Path { path: "../core" } }] }"#;
        let core_pkg = r#"Package { name: "core", deps: [] }"#;
        let rels = run(
            &[
                ("package.blood", root_pkg),
                ("core/package.blood", core_pkg),
            ],
            true,
        );
        assert!(
            !rels.iter().any(|r| r.kind == "IMPORTS"
                && r.from_id == "file:package.blood"
                && r.to_id == "file:core/package.blood"),
            "root ../core path dep must not import in-repo core/package.blood: {rels:?}"
        );
    }

    #[test]
    fn typed_closure_return_binds_implicit_enum_variant() {
        let src = r#"
namespace app
enum State { Ready, Busy }
fn caller() -> fn() -> State {
    || -> State { .Ready }
}
fn caller_with_param() -> fn(i32) -> State {
    |x: i32| -> State { .Busy }
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        assert!(
            rels.iter().any(|r| r.kind == "USES_TYPE"
                && r.from_id.contains("::app.caller:")
                && r.to_id.contains("State.Ready")),
            "expected typed closure body .Ready to emit USES_TYPE to State.Ready, got {rels:?}"
        );
        assert!(
            rels.iter().any(|r| r.kind == "USES_TYPE"
                && r.from_id.contains("::app.caller_with_param:")
                && r.to_id.contains("State.Busy")),
            "expected typed closure body .Busy to emit USES_TYPE to State.Busy, got {rels:?}"
        );
    }

    #[test]
    fn shadowing_callable_param_blocks_global_return_type_inference() {
        let src = r#"
namespace app
struct A {}
fn A.run(self: A) -> i32 { 1 }
struct B {}
fn B.run(self: B) -> i32 { 2 }
fn make() -> A { A {} }
fn caller(make: fn() -> B) -> i32 {
    let x = make()
    x.run()
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        assert!(
            !rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.contains("::app.caller:")
                && r.to_id.contains("A.run")),
            "shadowing param make must not infer global make() -> A and call A.run: {rels:?}"
        );
    }

    #[test]
    fn cross_package_same_namespace_preserves_receiver_package_identity() {
        let pkg_a = r#"Package {
    name: "a",
    deps: [
        Dep { name: "b", source: .Path { path: "../b" } },
    ],
}"#;
        let pkg_b = r#"Package { name: "b", deps: [] }"#;
        let b_src = r#"
namespace shared
struct Token {}
fn Token.run(self: Token) -> i32 { 1 }
fn make() -> shared.Token { Token {} }
fn make_opt() -> Option<shared.Token> { .None }
"#;
        let a_src = r#"
namespace shared
struct Token {}
fn Token.run(self: Token) -> i32 { 2 }
fn caller() -> i32 {
    let t = make()
    t.run()
}
fn caller_opt() -> i32 {
    if make_opt() is .Some(t) {
        t.run()
    } else {
        0
    }
}
"#;
        let rels = run(
            &[
                ("a/package.blood", pkg_a),
                ("a/main.blood", a_src),
                ("b/package.blood", pkg_b),
                ("b/main.blood", b_src),
            ],
            true,
        );
        assert!(
            rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.starts_with("a/main.blood::shared.caller:")
                && r.to_id.starts_with("b/main.blood::shared.Token.run:")),
            "expected a/main.blood caller to bind t.run() to b's Token.run, got {rels:?}"
        );
        assert!(
            !rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.starts_with("a/main.blood::shared.caller:")
                && r.to_id.starts_with("a/main.blood::shared.Token.run:")),
            "caller must not bind b.make().run() to a's Token.run: {rels:?}"
        );
        assert!(
            rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.starts_with("a/main.blood::shared.caller_opt:")
                && r.to_id.starts_with("b/main.blood::shared.Token.run:")),
            "expected a/main.blood caller_opt to bind t.run() to b's Token.run, got {rels:?}"
        );
        assert!(
            !rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.starts_with("a/main.blood::shared.caller_opt:")
                && r.to_id.starts_with("a/main.blood::shared.Token.run:")),
            "caller_opt must not bind b.make_opt() unwrap to a's Token.run: {rels:?}"
        );
    }

    #[test]
    fn callable_type_retains_parameter_types_for_param_and_uses_edges() {
        let src = r#"
namespace app
struct User {}
struct Resp {}
fn register(cb: fn(User) -> Resp) -> i32 { 0 }
fn register_closure(cb: (u: User) -> Resp, cb2: User -> Resp, cb3: |User| -> Resp) -> i32 { 0 }
struct Holder {
    handler: fn(User) -> Resp,
}
type Handler = fn(User) -> Resp
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("PARAM_TYPE", "::app.register:", "::app.User:"),
            "expected fn_type param User PARAM_TYPE on register, got {rels:?}"
        );
        assert!(
            has_rel("PARAM_TYPE", "::app.register:", "::app.Resp:"),
            "expected fn_type return Resp PARAM_TYPE on register, got {rels:?}"
        );
        assert!(
            has_rel("PARAM_TYPE", "::app.register_closure:", "::app.User:"),
            "expected closure type param User PARAM_TYPE on register_closure, got {rels:?}"
        );
        assert!(
            has_rel("PARAM_TYPE", "::app.register_closure:", "::app.Resp:"),
            "expected closure type return Resp PARAM_TYPE on register_closure, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.Holder.handler:", "::app.User:"),
            "expected Holder.handler field USES_TYPE User, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.Holder.handler:", "::app.Resp:"),
            "expected Holder.handler field USES_TYPE Resp, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.Handler:", "::app.User:"),
            "expected Handler alias USES_TYPE User, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.Handler:", "::app.Resp:"),
            "expected Handler alias USES_TYPE Resp, got {rels:?}"
        );
    }

    #[test]
    fn typed_closure_return_expr_and_expected_fn_type_context() {
        let src = r#"
namespace app
enum State { Ready, Busy }
enum Other { Idle }
fn outer() -> Other {
    let f = || -> State { .Ready }
    let g = || -> State { return .Ready }
    let h: fn() -> State = || { .Busy }
    let b = { () -> State => return .Ready }
    .Idle
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let ready_rel = rels.iter().find(|r| {
            r.kind == "USES_TYPE"
                && r.from_id.contains("::app.outer:")
                && r.to_id.contains("State.Ready")
        });
        let ready_ev_count = ready_rel.map_or(0, |r| r.evidence.len());
        assert!(
            ready_ev_count >= 3,
            "expected at least 3 State.Ready evidence items (closure tail, closure return, typed block return), got {ready_ev_count}: {ready_rel:?}"
        );
        assert!(
            rels.iter().any(|r| r.kind == "USES_TYPE"
                && r.from_id.contains("::app.outer:")
                && r.to_id.contains("State.Busy")),
            "expected expected fn() -> State closure to bind .Busy to State.Busy, got {rels:?}"
        );
        assert!(
            rels.iter().any(|r| r.kind == "USES_TYPE"
                && r.from_id.contains("::app.outer:")
                && r.to_id.contains("Other.Idle")),
            "expected outer tail .Idle to bind to Other.Idle, got {rels:?}"
        );
    }

    #[test]
    fn namespace_qualified_enum_variant_emits_uses_type_in_expr_and_pattern() {
        let state_src = r#"
namespace app
enum State {
    Ready,
    Payload { x: i32 },
    Wrap(i32),
}
"#;
        let consumer_src = r#"
namespace consumer
fn check() -> i32 {
    let s = app.State.Ready
    let _p = app.State.Payload { x: 1 }
    match s {
        app.State.Ready => 1,
        app.State.Payload { x } => x,
        app.State.Wrap(n) => n,
    }
}
"#;
        let rels = run(
            &[
                ("app/state.blood", state_src),
                ("consumer/main.blood", consumer_src),
            ],
            true,
        );
        let has_rel = |kind: &str, to: &str| {
            rels.iter().any(|r| {
                r.kind == kind && r.from_id.contains("::consumer.check:") && r.to_id.contains(to)
            })
        };
        assert!(
            has_rel("USES_TYPE", "::app.State.Ready:"),
            "expected namespace-qualified app.State.Ready USES_TYPE, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.State.Payload:"),
            "expected namespace-qualified app.State.Payload USES_TYPE, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.State.Wrap:"),
            "expected namespace-qualified app.State.Wrap USES_TYPE, got {rels:?}"
        );
        assert!(
            has_rel("CONSTRUCTS", "::app.State.Payload:"),
            "expected namespace-qualified app.State.Payload CONSTRUCTS, got {rels:?}"
        );
    }

    #[test]
    fn type_alias_expands_for_receiver_method_field_and_terminates_on_cycles() {
        let src = r#"
namespace app
struct Inner {}
fn Inner.ping(self: Inner) -> i32 { 7 }
struct Widget { inner: Inner }
fn Widget.run(self: Widget) -> i32 { 1 }
type Alias = Widget
type Alias2 = Alias
type LoopA = LoopB
type LoopB = LoopA
fn caller(x: Alias2, y: LoopA) -> i32 {
    let _ = x.run()
    let _ = x.inner.ping()
    let _ = y.run()
    0
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        assert!(
            rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.contains("::app.caller:")
                && r.to_id.contains("::app.Widget.run:")),
            "expected Alias2 receiver x.run() to resolve to Widget.run, got {rels:?}"
        );
        assert!(
            rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.contains("::app.caller:")
                && r.to_id.contains("::app.Inner.ping:")),
            "expected Alias2 field chain x.inner.ping() to resolve to Inner.ping, got {rels:?}"
        );
    }

    #[test]
    fn multi_fails_clause_resolves_unique_variant_and_rejects_ambiguous() {
        let src = r#"
namespace app
enum ErrA { Bad, Detail { code: i32 }, Shared }
enum ErrB { Other, Shared }
fn f_unique() -> i32 fails { ErrA, ErrB } {
    fail .Bad
}
fn f_detail() -> i32 fails { ErrA, ErrB } {
    fail .Detail { code: 1 }
}
fn f_ambig() -> i32 fails { ErrA, ErrB } {
    fail .Shared
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("USES_TYPE", "::app.f_unique:", "::app.ErrA.Bad:"),
            "expected unique fail .Bad to emit USES_TYPE to ErrA.Bad, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.f_detail:", "::app.ErrA.Detail:"),
            "expected unique fail .Detail to emit USES_TYPE to ErrA.Detail, got {rels:?}"
        );
        assert!(
            has_rel("CONSTRUCTS", "::app.f_detail:", "::app.ErrA.Detail:"),
            "expected unique fail .Detail to emit CONSTRUCTS to ErrA.Detail, got {rels:?}"
        );
        assert!(
            !has_rel("USES_TYPE", "::app.f_ambig:", "Shared"),
            "ambiguous fail .Shared must not emit USES_TYPE, got {rels:?}"
        );
    }

    #[test]
    fn non_fail_implicit_variant_does_not_fall_back_to_fails_clause() {
        let src = r#"
namespace app
enum ErrA { Bad, Detail { code: i32 }, Shared }
enum ErrB { Other, Shared }
enum OuterErr { Bad }
fn inner_ab() -> i32 fails { ErrA, ErrB } { 1 }
fn inner_a() -> i32 fails { ErrA } { 1 }
fn inner_b() -> i32 fails { ErrB } { 1 }
fn f_catch() -> i32 fails { OuterErr } {
    try { inner_ab() } catch { .Bad => 0 }
}
fn f_catch_no_callees() -> i32 fails { OuterErr } {
    try { 1 } catch { .Bad => 0 }
}
fn f_catch_ambig() -> i32 fails { OuterErr } {
    try { inner_a() + inner_b() } catch { .Shared => 0 }
}
fn f_unknown_arg() -> i32 fails { ErrA, ErrB } {
    let _ = unknown_fn(.Bad)
    let _ = unknown_fn(.Detail { code: 1 })
    0
}
fn f_wrong_expected() -> i32 fails { ErrA, ErrB } {
    let _x: ErrB = .Bad
    0
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("USES_TYPE", "::app.f_catch:", "::app.ErrA.Bad:"),
            "expected catch .Bad to resolve from inner_ab's fails clause ErrA.Bad, got {rels:?}"
        );
        assert!(
            !has_rel("USES_TYPE", "::app.f_catch:", "::app.OuterErr.Bad:"),
            "catch .Bad must not resolve to enclosing function's OuterErr.Bad, got {rels:?}"
        );
        assert!(
            !has_rel(
                "USES_TYPE",
                "::app.f_catch_no_callees:",
                "::app.OuterErr.Bad:"
            ),
            "catch .Bad with non-failing try body must not use OuterErr.Bad, got {rels:?}"
        );
        assert!(
            !has_rel("USES_TYPE", "::app.f_catch_ambig:", "Shared"),
            "ambiguous catch .Shared across inner_a and inner_b must not emit USES_TYPE, got {rels:?}"
        );
        assert!(
            !has_rel("USES_TYPE", "::app.f_unknown_arg:", "::app.ErrA.Bad:"),
            "non-fail unknown_fn(.Bad) must not fall back to fails clause, got {rels:?}"
        );
        assert!(
            !has_rel("USES_TYPE", "::app.f_unknown_arg:", "::app.ErrA.Detail:"),
            "non-fail unknown_fn(.Detail) must not fall back to fails clause, got {rels:?}"
        );
        assert!(
            !has_rel("CONSTRUCTS", "::app.f_unknown_arg:", "::app.ErrA.Detail:"),
            "non-fail unknown_fn(.Detail) must not emit CONSTRUCTS via fails clause, got {rels:?}"
        );
        assert!(
            !has_rel("USES_TYPE", "::app.f_wrong_expected:", "::app.ErrA.Bad:"),
            "resolved expected type ErrB without .Bad must not fall back to fails clause, got {rels:?}"
        );
    }

    #[test]
    fn qualified_owner_member_respects_direct_vs_transitive_package_visibility() {
        let ws = r#"Workspace { members: ["pkg_a", "pkg_b", "pkg_c"] }"#;
        let pa = r#"Package { name: "a", deps: [Dep { name: "b", source: .Path { path: "../pkg_b" } }] }"#;
        let pb = r#"Package { name: "b", deps: [Dep { name: "c", source: .Path { path: "../pkg_c" } }] }"#;
        let pc = r#"Package { name: "c", deps: [] }"#;
        let b_src = r#"
namespace b
struct Tool {}
fn Tool.run() -> i32 { 1 }
"#;
        let c_src = r#"
namespace c
struct Hidden {}
fn Hidden.run() -> i32 { 2 }
"#;
        let a_src = r#"
namespace a
fn caller() -> i32 {
    let _ = b.Tool.run()
    let _ = c.Hidden.run()
    0
}
"#;
        let rels = run(
            &[
                ("workspace.blood", ws),
                ("pkg_a/package.blood", pa),
                ("pkg_b/package.blood", pb),
                ("pkg_c/package.blood", pc),
                ("pkg_b/lib.blood", b_src),
                ("pkg_c/lib.blood", c_src),
                ("pkg_a/main.blood", a_src),
            ],
            true,
        );
        assert!(
            rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.contains("::a.caller:")
                && r.to_id.contains("::b.Tool.run:")),
            "expected direct dep b.Tool.run() to resolve, got {rels:?}"
        );
        assert!(
            !rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.contains("::a.caller:")
                && r.to_id.contains("::c.Hidden.run:")),
            "transitive-only c.Hidden.run() must not resolve from pkg_a, got {rels:?}"
        );
    }

    #[test]
    fn enum_variant_receiver_infers_parent_enum_for_method_calls() {
        let src = r#"
namespace app
enum State {
    Ready,
    Wrap(i32),
    Payload { x: i32 },
}
fn State.check(self: State) -> i32 { 1 }
fn caller() -> i32 {
    let s1 = State.Ready
    let s2 = app.State.Ready
    let s3 = State.Wrap(1)
    let s4 = State.Payload { x: 1 }
    s1.check() + s2.check() + s3.check() + s4.check()
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let call_rel = rels.iter().find(|r| {
            r.kind == "CALLS"
                && r.from_id.contains("::app.caller:")
                && r.to_id.contains("::app.State.check:")
        });
        let ev_count = call_rel.map_or(0, |r| r.evidence.len());
        assert_eq!(
            ev_count, 4,
            "expected all 4 variant receiver forms to call State.check, got {call_rel:?}"
        );
    }

    #[test]
    fn top_level_constant_receiver_infers_const_type_unless_shadowed() {
        let src = r#"
namespace app
struct Widget {}
fn Widget.run(self: Widget) -> i32 { 1 }
struct Other {}
fn Other.run(self: Other) -> i32 { 2 }
const DEFAULT: Widget = Widget {}
fn use_const() -> i32 {
    DEFAULT.run()
}
fn shadowed_const(DEFAULT: Other) -> i32 {
    DEFAULT.run()
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        assert!(
            rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.contains("::app.use_const:")
                && r.to_id.contains("::app.Widget.run:")),
            "expected unshadowed DEFAULT.run() to call Widget.run, got {rels:?}"
        );
        assert!(
            rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.contains("::app.shadowed_const:")
                && r.to_id.contains("::app.Other.run:")),
            "expected shadowed DEFAULT.run() to call Other.run, got {rels:?}"
        );
        assert!(
            !rels.iter().any(|r| r.kind == "CALLS"
                && r.from_id.contains("::app.shadowed_const:")
                && r.to_id.contains("::app.Widget.run:")),
            "shadowed DEFAULT.run() must not call Widget.run, got {rels:?}"
        );
    }

    #[test]
    fn conditional_let_else_uses_pre_pattern_local_scope() {
        let src = r#"
namespace app
struct A {}
fn A.run(self: A) -> i32 { 1 }
struct B {}
fn B.run(self: B) -> i32 { 2 }
fn check_else(x: A, maybe: Option<B>) -> i32 {
    let .Some(x) = maybe else { return x.run() }
    0
}
fn check_after(x: A, maybe: Option<B>) -> i32 {
    let .Some(x) = maybe else { return 0 }
    x.run()
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("CALLS", "::app.check_else:", "::app.A.run:"),
            "expected let-else fallback x.run() to use outer A binding, got {rels:?}"
        );
        assert!(
            !has_rel("CALLS", "::app.check_else:", "::app.B.run:"),
            "let-else fallback x.run() must not see pattern-bound B, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.check_after:", "::app.B.run:"),
            "expected post-let-else x.run() to use pattern-bound B, got {rels:?}"
        );
        assert!(
            !has_rel("CALLS", "::app.check_after:", "::app.A.run:"),
            "post-let-else x.run() must not resolve to shadowed outer A, got {rels:?}"
        );
    }

    #[test]
    fn deeply_dotted_unresolved_type_path_does_not_stack_overflow() {
        let mut path = String::from("a");
        for i in 0..5000 {
            path.push_str(".\ns");
            path.push_str(&i.to_string());
        }
        let src = format!("fn f(x: {path}) -> i32 {{ 0 }}\n");
        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let rels = run(&[("deep.blood", &src)], true);
                assert!(
                    rels.is_empty(),
                    "unresolved dotted path must not emit spurious edges: {rels:?}"
                );
            })
            .expect("spawn 2 MiB worker");
        handle
            .join()
            .expect("deeply dotted type path must not overflow stack");
    }

    #[test]
    fn enclosing_trait_and_impl_type_params_bind_bound_method_calls() {
        let src = r#"
namespace app
trait Op {
    fn op(self: Self) -> i32;
}
trait Container<T: Op> {
    fn run(x: T) -> i32 {
        x.op()
    }
}
struct Boxed<T> { val: T }
impl<T: Op> Container<T> for Boxed<T> {
    fn run(x: T) -> i32 {
        x.op()
    }
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let calls_to_op: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "CALLS" && r.to_id.contains("::app.Op.op:"))
            .map(|r| r.from_id.as_str())
            .collect();
        assert!(
            calls_to_op.len() >= 2,
            "expected CALLS to Op.op from both trait default method and impl method, got {calls_to_op:?} (all: {rels:?})"
        );
    }

    #[test]
    fn try_body_local_receiver_resolves_catch_variant_over_namespace() {
        let ns_c = r#"
namespace c
enum OtherErr { Timeout }
fn send() -> i32 fails { OtherErr } { 0 }
"#;
        let app = r#"
namespace app
enum ClientErr { Timeout }
struct Client {}
fn Client.send(self: Client) -> i32 fails { ClientErr } { 0 }
fn run() -> i32 {
    try {
        let c = Client {}
        c.send()
    } catch {
        .Timeout => 1,
    }
}
"#;
        let rels = run(&[("c/mod.blood", ns_c), ("app/main.blood", app)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("USES_TYPE", "::app.run:", "::app.ClientErr.Timeout:"),
            "expected try-local c.send() catch .Timeout to bind to ClientErr.Timeout, got {rels:?}"
        );
        assert!(
            !has_rel("USES_TYPE", "::app.run:", "::c.OtherErr.Timeout:"),
            "try-local c.send() catch .Timeout must not bind to namespace c.OtherErr.Timeout, got {rels:?}"
        );
    }

    #[test]
    fn dot_call_skips_non_self_companion_receiver_for_arg_expected_type() {
        let std_bytes = r#"
namespace std.bytes
enum Mode { Ready, Busy }
fn choose(b: [u8], mode: Mode) -> i32 { 0 }
"#;
        let app = r#"
namespace app
service Store {
    fn save(m: std.bytes.Mode) -> i32;
}
fn caller(bytes: [u8]) -> i32 {
    bytes.choose(.Ready)
}
fn call_svc(s: Store) -> i32 {
    s.save(.Busy)
}
"#;
        let rels = run(
            &[("std/bytes.blood", std_bytes), ("app/main.blood", app)],
            true,
        );
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("USES_TYPE", "::app.caller:", "::std.bytes.Mode.Ready:"),
            "expected bytes.choose(.Ready) to skip non-self receiver param b and bind .Ready to Mode.Ready, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.call_svc:", "::std.bytes.Mode.Busy:"),
            "expected s.save(.Busy) service op to keep arg 0 at Mode and bind .Busy to Mode.Busy, got {rels:?}"
        );
    }

    #[test]
    fn local_shadowing_blocks_explicit_variant_expr_but_not_pattern() {
        let src = r#"
namespace app
enum State { Ready }
struct Holder { Ready: i32 }
fn shadowed_expr(State: Holder) -> i32 {
    State.Ready
}
fn unshadowed_expr() -> State {
    State.Ready
}
fn pattern_not_shadowed(State: Holder, s: State) -> i32 {
    match s {
        State.Ready => 1,
    }
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            !has_rel("USES_TYPE", "::app.shadowed_expr:", "::app.State.Ready:"),
            "shadowed param State.Ready must not resolve as enum variant, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.unshadowed_expr:", "::app.State.Ready:"),
            "unshadowed State.Ready must resolve as enum variant, got {rels:?}"
        );
        assert!(
            has_rel(
                "USES_TYPE",
                "::app.pattern_not_shadowed:",
                "::app.State.Ready:"
            ),
            "pattern State.Ready must still resolve as enum variant despite local State, got {rels:?}"
        );
    }

    #[test]
    fn call_result_receiver_does_not_collapse_to_namespace_function() {
        let ns_client = r#"
namespace client
fn run() -> i32 { 1 }
"#;
        let app = r#"
namespace app
enum Mode { Ready }
struct Widget {}
fn Widget.run(self: Widget) -> i32 { 2 }
fn Widget.choose(self: Widget, m: Mode) -> i32 { 3 }
fn client() -> Widget { Widget {} }
fn caller() -> i32 {
    client().run()
}
fn caller_arg() -> i32 {
    client().choose(.Ready)
}
"#;
        let rels = run(
            &[("client/mod.blood", ns_client), ("app/main.blood", app)],
            true,
        );
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("CALLS", "::app.caller:", "::app.Widget.run:"),
            "expected client().run() to resolve to Widget.run via return type, got {rels:?}"
        );
        assert!(
            !has_rel("CALLS", "::app.caller:", "::client.run:"),
            "client().run() must not collapse to namespace client.run, got {rels:?}"
        );
        assert!(
            has_rel("USES_TYPE", "::app.caller_arg:", "::app.Mode.Ready:"),
            "expected client().choose(.Ready) to resolve arg to Mode.Ready, got {rels:?}"
        );
    }

    #[test]
    fn provide_constructor_call_emits_configures_and_calls() {
        let src = r#"
namespace app
service S1 { fn a() -> i32; }
layer L1: S1 { fn a() -> i32 { 1 } }
fn make_layer() -> L1 { L1 }
fn make_generic<T>() -> L1 { L1 }
fn use_direct_layer_call() -> i32 {
    provide { L1() } {
        0
    }
}
fn use_direct_call() -> i32 {
    provide { make_layer() } {
        0
    }
}
fn use_assigned_generic_call() -> i32 {
    provide { S1 = make_generic<i32>() } {
        0
    }
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("CONFIGURES", "::app.use_direct_layer_call:", "::app.S1:"),
            "expected provide {{ L1() }} to emit CONFIGURES to S1, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.use_direct_layer_call:", "::app.L1:"),
            "expected provide {{ L1() }} to emit CALLS to L1, got {rels:?}"
        );
        assert!(
            has_rel("CONFIGURES", "::app.use_direct_call:", "::app.S1:"),
            "expected provide {{ make_layer() }} to emit CONFIGURES to S1, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.use_direct_call:", "::app.make_layer:"),
            "expected provide {{ make_layer() }} to emit CALLS to make_layer, got {rels:?}"
        );
        assert!(
            has_rel(
                "CONFIGURES",
                "::app.use_assigned_generic_call:",
                "::app.S1:"
            ),
            "expected provide {{ S1 = make_generic<i32>() }} to emit CONFIGURES to S1, got {rels:?}"
        );
        assert!(
            has_rel(
                "CALLS",
                "::app.use_assigned_generic_call:",
                "::app.make_generic:"
            ),
            "expected provide {{ S1 = make_generic<i32>() }} to emit CALLS to make_generic, got {rels:?}"
        );
    }

    #[test]
    fn where_clause_bounds_merge_with_type_params_for_method_calls() {
        let src = r#"
namespace app
trait Op {
    fn op(self: Self) -> i32;
}
fn free_where<T>(x: T) -> i32 where T: Op {
    x.op()
}
trait C<T> {
    fn run(x: T) -> i32 where T: Op {
        x.op()
    }
}
struct Boxed<T> { val: T }
impl<T> C<T> for Boxed<T> {
    fn run(x: T) -> i32 where T: Op {
        x.op()
    }
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let calls_to_op: Vec<_> = rels
            .iter()
            .filter(|r| r.kind == "CALLS" && r.to_id.contains("::app.Op.op:"))
            .map(|r| r.from_id.as_str())
            .collect();
        assert!(
            calls_to_op.iter().any(|f| f.contains("::app.free_where:")),
            "expected free_where<T> where T: Op to call Op.op, got {calls_to_op:?}"
        );
        assert!(
            calls_to_op.iter().any(|f| f.contains("::app.C.run:")),
            "expected trait C<T> where T: Op default method to call Op.op, got {calls_to_op:?}"
        );
        assert!(
            calls_to_op.iter().any(|f| f.contains("impl C for Boxed")),
            "expected impl<T> C<T> for Boxed<T> where T: Op method to call Op.op, got {calls_to_op:?}"
        );
    }

    #[test]
    fn is_condition_and_chain_exposes_bindings_to_rhs_only() {
        let src = r#"
namespace app
struct A {}
fn A.ok(self: A) -> bool { true }
struct B {}
fn B.ok(self: B) -> bool { true }
fn check_and(x: A, opt: Option<B>) -> i32 {
    if opt is .Some(x) && x.ok() { 1 } else { 0 }
}
fn check_or(x: A, opt: Option<B>) -> bool {
    opt is .Some(x) || x.ok()
}
fn check_else(x: A, opt: Option<B>) -> bool {
    if opt is .Some(x) && x.ok() { true } else { x.ok() }
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("CALLS", "::app.check_and:", "::app.B.ok:"),
            "expected RHS x.ok() of `opt is .Some(x) && x.ok()` to call B.ok, got {rels:?}"
        );
        assert!(
            !has_rel("CALLS", "::app.check_and:", "::app.A.ok:"),
            "RHS x.ok() of `opt is .Some(x) && x.ok()` must not bind to outer A, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.check_or:", "::app.A.ok:"),
            "expected RHS x.ok() of `opt is .Some(x) || x.ok()` to use outer A.ok, got {rels:?}"
        );
        assert!(
            !has_rel("CALLS", "::app.check_or:", "::app.B.ok:"),
            "`||` must not expose left-side `is` binding to RHS, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.check_else:", "::app.B.ok:"),
            "expected condition RHS in check_else to call B.ok, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.check_else:", "::app.A.ok:"),
            "expected else branch in check_else to call outer A.ok after restoring env, got {rels:?}"
        );
    }

    #[test]
    fn generic_type_param_does_not_resolve_to_global_type_during_canonicalization() {
        let src = r#"
namespace app
struct T {}
fn T.run(self: T) -> i32 { 1 }
struct Other {}
fn identity<T>(x: T) -> T { x }
fn make_t() -> T { T {} }
struct Wrap<T> { inner: T }
type Id<T> = T
fn caller_generic(o: Other, w: Wrap<Other>, a: Id<Other>) -> i32 {
    let _ = identity(o).run()
    let _ = w.inner.run()
    let _ = a.run()
    0
}
fn caller_concrete() -> i32 {
    make_t().run()
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            !has_rel("CALLS", "::app.caller_generic:", "::app.T.run:"),
            "generic T in identity<T> and Wrap<T>.inner must not resolve to global T.run, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.caller_concrete:", "::app.T.run:"),
            "concrete make_t().run() must still resolve to T.run, got {rels:?}"
        );
    }

    #[test]
    fn root_manifest_preserves_std_package_and_prelude() {
        let root_pkg = r#"Package { name: "app", deps: [] }"#;
        let std_src = r#"
namespace std
@prelude
enum Option<T> { Some(T), None }
fn std_fn() -> i32 { app_secret() }
"#;
        let app_src = r#"
namespace app
fn app_secret() -> i32 { 1 }
fn use_opt(o: Option<i32>) -> i32 { 0 }
"#;
        let rels = run(
            &[
                ("package.blood", root_pkg),
                ("std/option.blood", std_src),
                ("app/main.blood", app_src),
            ],
            true,
        );
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("PARAM_TYPE", "::app.use_opt:", "::std.Option:"),
            "expected app.use_opt PARAM_TYPE to std.Option via prelude under root manifest, got {rels:?}"
        );
        assert!(
            !has_rel("CALLS", "::std.std_fn:", "::app.app_secret:"),
            "std.std_fn must not resolve app.app_secret under root manifest, got {rels:?}"
        );
    }

    #[test]
    fn while_is_condition_binds_body_and_restores_outer_scope() {
        let src = r#"
namespace app
struct A {}
fn A.run(self: A) -> i32 { 1 }
struct B {}
fn B.run(self: B) -> i32 { 2 }
fn B.ok(self: B) -> bool { true }
fn in_while(x: A, opt: Option<B>) -> i32 {
    while opt is .Some(x) {
        let _ = x.run()
        break
    }
    0
}
fn after_while(x: A, opt: Option<B>) -> i32 {
    while opt is .Some(x) && x.ok() {
        let _ = x.run()
        break
    }
    x.run()
}
"#;
        let rels = run(&[("app/main.blood", src)], true);
        let has_rel = |kind: &str, from: &str, to: &str| {
            rels.iter()
                .any(|r| r.kind == kind && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(
            has_rel("CALLS", "::app.in_while:", "::app.B.run:"),
            "expected while opt is .Some(x) body to call B.run, got {rels:?}"
        );
        assert!(
            !has_rel("CALLS", "::app.in_while:", "::app.A.run:"),
            "while opt is .Some(x) body must not bind to outer A, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.after_while:", "::app.B.ok:"),
            "expected while condition RHS to call B.ok, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.after_while:", "::app.B.run:"),
            "expected while body in after_while to call B.run, got {rels:?}"
        );
        assert!(
            has_rel("CALLS", "::app.after_while:", "::app.A.run:"),
            "expected x.run() after while loop to restore outer A.run, got {rels:?}"
        );
    }
}
