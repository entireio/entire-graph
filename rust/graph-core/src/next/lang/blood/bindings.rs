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
                if !compare
                    && integer(&left)
                    && left.peel_view() == right.peel_view()
                    && crate::next::use_family("Blood")
                {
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
