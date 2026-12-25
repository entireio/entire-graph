//! Imports and cross-file references for Clojure, F#, Haskell, R and
//! Protocol Buffers. Facts come from each file's syntax tree
//! (`syntax::references`); a reference becomes an edge only when exactly
//! one declaration is visible under the language's scoping rules.
use super::*;
use crate::syntax::references::{facts, Facts, Import, ImportKind, Ref, RefKind};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Family {
    Clojure,
    FSharp,
    Haskell,
    R,
    Proto,
}

fn family(language: &str) -> Option<Family> {
    Some(match language {
        "Clojure" | "ClojureScript" => Family::Clojure,
        "F#" => Family::FSharp,
        "Haskell" => Family::Haskell,
        "R" => Family::R,
        "Protocol Buffers" => Family::Proto,
        _ => return None,
    })
}

struct Unit<'a> {
    file: &'a File,
    family: Family,
    facts: Facts,
}

struct Index<'a> {
    units: Vec<Unit<'a>>,
    /// Declarations by short name, with their unit.
    by_name: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
    by_id: HashMap<&'a str, &'a Symbol>,
    /// Protocol Buffers messages and enums by package-qualified name.
    proto_types: HashMap<String, Vec<(usize, &'a Symbol)>>,
    /// Protocol Buffers files by each path suffix that starts a component.
    proto_suffixes: HashMap<&'a str, Vec<usize>>,
    /// Declared module, namespace or package names, per family.
    modules: HashMap<(Family, String), Vec<usize>>,
    paths: HashMap<(Family, String), usize>,
}

fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Whether `name` is `suffix` or ends with `.suffix`.
fn ends_with_component(name: &str, suffix: &str) -> bool {
    name == suffix
        || name
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let units: Vec<_> = inv
        .files
        .iter()
        .filter(|f| !f.skip)
        .filter_map(|f| {
            let family = family(&f.language)?;
            Some(Unit {
                file: f,
                family,
                facts: facts(&f.language, &f.content)?,
            })
        })
        .collect();
    if units.is_empty() {
        return;
    }
    let mut modules: HashMap<_, Vec<usize>> = HashMap::new();
    let mut paths = HashMap::new();
    for (i, u) in units.iter().enumerate() {
        paths.insert((u.family, u.file.path.to_string()), i);
        let names = u
            .facts
            .module
            .iter()
            .chain(u.facts.scopes.iter().map(|s| &s.name));
        for name in names {
            let entry = modules.entry((u.family, name.clone())).or_default();
            if !entry.contains(&i) {
                entry.push(i);
            }
        }
    }
    let mut by_name: HashMap<_, Vec<_>> = HashMap::new();
    let mut by_id = HashMap::new();
    let mut proto_types: HashMap<_, Vec<_>> = HashMap::new();
    let mut proto_suffixes: HashMap<_, Vec<_>> = HashMap::new();
    for (i, u) in units.iter().enumerate() {
        if u.family == Family::Proto {
            let path = u.file.path.as_str();
            let starts = std::iter::once(0).chain(path.match_indices('/').map(|(at, _)| at + 1));
            for start in starts {
                proto_suffixes.entry(&path[start..]).or_default().push(i);
            }
        }
        for s in &u.file.symbols {
            by_name.entry(last(&s.name)).or_default().push((i, s));
            by_id.insert(s.id.as_str(), s);
            if u.family == Family::Proto && matches!(s.kind.as_str(), "message" | "enum") {
                let full = match u.facts.module.as_deref() {
                    Some(package) if !package.is_empty() => {
                        format!("{package}.{}", s.qualified_name)
                    }
                    _ => s.qualified_name.clone(),
                };
                proto_types.entry(full).or_default().push((i, s));
            }
        }
    }
    let index = Index {
        units,
        by_name,
        by_id,
        proto_types,
        proto_suffixes,
        modules,
        paths,
    };
    for i in 0..index.units.len() {
        let imported = index.imports(i, emit);
        let u = &index.units[i];
        // Files reached through imports: sourced R files, and the Protocol
        // Buffers files whose declarations an import makes visible.
        let reach = match u.family {
            Family::R => index.r_sourced(i, &imported),
            Family::Proto => index.proto_visible(i, &imported),
            _ => BTreeSet::new(),
        };
        let mut emitted = HashSet::new();
        for r in &u.facts.refs {
            let Some((from, to, kind, resolution)) = (match u.family {
                Family::Clojure => index.clojure(i, &imported, r),
                Family::FSharp => index.fsharp(i, r),
                Family::Haskell => index.haskell(i, &imported, r),
                Family::R => index.r(i, &reach, r),
                Family::Proto => index.proto(i, &reach, r),
            }) else {
                continue;
            };
            let kinds: &[&str] = match kind {
                RefKind::Call => &["CALLS"],
                RefKind::Construct => &["CONSTRUCTS"],
                RefKind::Extends => &["EXTENDS", "INHERITS"],
                RefKind::Implements => &["IMPLEMENTS"],
                RefKind::Field => &["USES_TYPE"],
                RefKind::Param => &["PARAM_TYPE"],
                RefKind::Return => &["RETURNS_TYPE"],
            };
            for &relation in kinds {
                let structural = !matches!(relation, "CALLS" | "CONSTRUCTS");
                if structural && !inv.full {
                    continue;
                }
                if !emitted.insert((from.to_owned(), to.id.as_str(), relation)) {
                    continue;
                }
                emit(index.relation(i, from, to, relation, resolution, r));
            }
        }
    }
}

impl<'a> Index<'a> {
    fn relation(
        &self,
        unit: usize,
        from: &str,
        to: &Symbol,
        kind: &str,
        resolution: &str,
        r: &Ref,
    ) -> Relation {
        let file = self.units[unit].file;
        let local = to.file_path == file.path.as_str();
        let language = &file.language;
        let reason = match kind {
            "CALLS" => format!("{language} call resolved through its scope and imports"),
            "CONSTRUCTS" => {
                format!("{language} construction resolved through its scope and imports")
            }
            "EXTENDS" | "INHERITS" | "IMPLEMENTS" => {
                format!("{kind} {language} supertype resolved through its scope and imports")
            }
            _ => format!("{language} type reference resolved through its scope and imports"),
        };
        // A declaration in the same file needs no import to reach it. A
        // match by name alone ranks below one an import decided.
        let (resolution, confidence, scope) = if local {
            ("exact", 0.92, "file")
        } else if resolution == "name_only" {
            ("name_only", 0.68, "workspace")
        } else {
            (resolution, 0.88, "module")
        };
        Relation {
            from_id: from.to_owned(),
            to_id: to.id.clone(),
            kind: kind.into(),
            confidence,
            reason,
            relation_scope: scope.into(),
            resolution: resolution.into(),
            target_kind: "symbol".into(),
            evidence: vec![Evidence::new(
                match r.kind {
                    RefKind::Call => "call_site",
                    RefKind::Construct => "construction_site",
                    RefKind::Extends | RefKind::Implements => "type_declaration",
                    _ => "type_reference",
                },
                &file.path,
                r.line,
                r.line,
                &if r.qualifier.is_empty() {
                    r.name.clone()
                } else {
                    format!("{}.{}", r.qualifier, r.name)
                },
            )],
            ..Default::default()
        }
    }

    /// Emits the file's IMPORTS and returns, per import, the units it names.
    fn imports(&self, unit: usize, emit: &mut dyn FnMut(Relation)) -> Vec<Vec<usize>> {
        let u = &self.units[unit];
        let mut out = Vec::with_capacity(u.facts.imports.len());
        let mut seen = HashSet::new();
        for import in &u.facts.imports {
            let targets: Vec<usize> = match (u.family, import.kind) {
                (_, ImportKind::Package) => Vec::new(),
                (Family::R, ImportKind::Path) => self.r_source(unit, &import.spec),
                (Family::Proto, _) => self.proto_import(unit, &import.spec),
                (Family::FSharp, _) => self.fsharp_open(unit, import),
                (family, _) => {
                    let found = self
                        .modules
                        .get(&(family, import.spec.clone()))
                        .cloned()
                        .unwrap_or_default();
                    // Two files declaring one module leave the import undecided.
                    if found.len() == 1 {
                        found
                    } else {
                        Vec::new()
                    }
                }
            };
            // An import of the file's own namespace names no other file.
            let own = targets.contains(&unit);
            let targets: Vec<usize> = targets.into_iter().filter(|&t| t != unit).collect();
            let evidence = Evidence::new(
                "import_statement",
                &u.file.path,
                import.line,
                import.line,
                &import.spec,
            );
            if targets.is_empty() {
                let undecided = matches!(u.family, Family::Clojure | Family::Haskell)
                    && self
                        .modules
                        .get(&(u.family, import.spec.clone()))
                        .is_some_and(|m| m.len() > 1);
                let id = format!("external:import:{}", import.spec);
                if !undecided && !own && seen.insert(id.clone()) {
                    emit(Relation {
                        from_id: u.file.id.clone(),
                        to_id: id,
                        kind: "IMPORTS".into(),
                        confidence: 0.8,
                        reason: "import declaration matched by language-specific scanner".into(),
                        relation_scope: "external".into(),
                        resolution: "name_only".into(),
                        target_kind: "external".into(),
                        evidence: vec![evidence],
                        ..Default::default()
                    });
                }
            } else {
                for &t in &targets {
                    let target = self.units[t].file;
                    if seen.insert(target.id.clone()) {
                        emit(Relation {
                            from_id: u.file.id.clone(),
                            to_id: target.id.clone(),
                            kind: "IMPORTS".into(),
                            confidence: 0.95,
                            reason: format!("{} import resolved to local file", u.file.language),
                            relation_scope: "module".into(),
                            resolution: "import_resolved".into(),
                            target_kind: "file".into(),
                            evidence: vec![evidence.clone()],
                            ..Default::default()
                        });
                    }
                }
            }
            out.push(targets);
        }
        out
    }

    fn symbols(&self, unit: usize) -> &'a [Symbol] {
        &self.units[unit].file.symbols
    }

    fn container(&self, s: &Symbol) -> Option<&'a Symbol> {
        self.by_id.get(s.container_id.as_str()).copied()
    }

    /// Declarations named `name` in the given units.
    fn named<'s>(
        &'s self,
        name: &str,
        units: impl Fn(usize) -> bool + 's,
    ) -> impl Iterator<Item = (usize, &'a Symbol)> + 's {
        self.by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |&(t, _)| units(t))
    }

    /// The innermost declaration in the file whose span holds `offset`.
    fn owner(
        &self,
        unit: usize,
        offset: usize,
        accept: impl Fn(&Symbol) -> bool,
    ) -> Option<&'a Symbol> {
        self.symbols(unit)
            .iter()
            .filter(|s| s.source_start_byte <= offset && offset < s.source_end_byte && accept(s))
            .min_by_key(|s| s.source_end_byte - s.source_start_byte)
    }

    /// The calling declaration, or the file for top-level code.
    /// As the ordinary call scan, code inside a type but outside its
    /// members has no caller.
    fn caller(&self, unit: usize, offset: usize) -> Option<&'a str> {
        match self.owner(unit, offset, |_| true) {
            None => Some(self.units[unit].file.id.as_str()),
            Some(s) if matches!(s.kind.as_str(), "function" | "method" | "variable") => {
                Some(s.id.as_str())
            }
            Some(_) => None,
        }
    }

    fn unique<'s>(mut candidates: impl Iterator<Item = &'s Symbol>) -> Option<&'s Symbol> {
        let first = candidates.next()?;
        candidates.all(|s| s.id == first.id).then_some(first)
    }

    // Clojure: namespaces, aliases and referred vars.

    fn clojure(
        &self,
        unit: usize,
        imported: &[Vec<usize>],
        r: &Ref,
    ) -> Option<(&'a str, &'a Symbol, RefKind, &'static str)> {
        let u = &self.units[unit];
        let wanted = |s: &Symbol| match r.kind {
            RefKind::Construct => s.kind == "class",
            RefKind::Implements => matches!(s.kind.as_str(), "interface" | "protocol"),
            // A protocol method dispatches through its protocol, not through
            // one record's implementation.
            _ => {
                s.kind == "function"
                    || s.kind == "method"
                        && self.container(s).is_some_and(|c| c.kind == "interface")
            }
        };
        // A private var is reachable only from its own file.
        let named = |units: &[usize]| {
            Self::unique(
                self.named(&r.name, |t| units.contains(&t))
                    .filter(|&(t, s)| t == unit || !self.units[t].facts.private.contains(&s.name))
                    .map(|(_, s)| s)
                    .filter(|s| wanted(s)),
            )
        };
        let (target, resolution) = if r.qualifier.is_empty() {
            if let Some(s) = named(&[unit]) {
                (s, "exact")
            } else {
                let mut units = Vec::new();
                for (import, targets) in u.facts.imports.iter().zip(imported) {
                    // A record is referred through its constructor functions.
                    let named = |names: &[String]| {
                        names.iter().any(|n| {
                            *n == r.name
                                || r.kind == RefKind::Construct
                                    && (n.strip_prefix("->") == Some(r.name.as_str())
                                        || n.strip_prefix("map->") == Some(r.name.as_str()))
                        })
                    };
                    let admits = match &import.names {
                        Some(names) if import.hiding => !named(names),
                        Some(names) => named(names),
                        None => !import.qualified,
                    };
                    if admits {
                        units.extend(targets);
                    }
                }
                (named(&units)?, "import_resolved")
            }
        } else {
            let mut units: Vec<usize> = Vec::new();
            for (import, targets) in u.facts.imports.iter().zip(imported) {
                if import.alias.as_deref() == Some(r.qualifier.as_str())
                    || import.spec == r.qualifier
                {
                    units.extend(targets);
                }
            }
            if u.facts.module.as_deref() == Some(r.qualifier.as_str()) {
                units.push(unit);
            }
            (named(&units)?, "import_resolved")
        };
        if r.kind == RefKind::Call && resolution == "exact" && target.kind == "function" {
            // The ordinary call scan resolves function calls within a file.
            return None;
        }
        let from = if r.kind == RefKind::Implements {
            self.owner(unit, r.offset, |s| s.kind == "class")?
                .id
                .as_str()
        } else {
            self.caller(unit, r.offset)?
        };
        (from != target.id).then_some((from, target, r.kind, resolution))
    }

    // F#: namespaces, modules and opens.

    /// The namespaces and modules enclosing `offset`, innermost last.
    fn fsharp_scopes(&self, unit: usize, offset: usize) -> Vec<&str> {
        let mut scopes: Vec<_> = self.units[unit]
            .facts
            .scopes
            .iter()
            .filter(|s| s.span.contains(&offset))
            .collect();
        scopes.sort_by_key(|s| s.name.len());
        scopes.into_iter().map(|s| s.name.as_str()).collect()
    }

    /// The namespace or module an `open` names: relative to an enclosing
    /// namespace or module, the innermost first, and then as written.
    fn fsharp_open_name(&self, unit: usize, import: &Import) -> Option<String> {
        // `module A.B` and `namespace A.B` also enclose `A`.
        let mut enclosing = Vec::new();
        for scope in self
            .fsharp_scopes(unit, import.scope.start)
            .into_iter()
            .rev()
        {
            let mut name = scope;
            loop {
                if !enclosing.contains(&name) {
                    enclosing.push(name);
                }
                match name.rsplit_once('.') {
                    Some((parent, _)) => name = parent,
                    None => break,
                }
            }
        }
        let mut names: Vec<_> = enclosing
            .into_iter()
            .map(|scope| format!("{scope}.{}", import.spec))
            .collect();
        names.push(import.spec.clone());
        names
            .into_iter()
            .find(|n| self.modules.contains_key(&(Family::FSharp, n.clone())))
    }

    fn fsharp_open(&self, unit: usize, import: &Import) -> Vec<usize> {
        self.fsharp_open_name(unit, import)
            .and_then(|n| self.modules.get(&(Family::FSharp, n)).cloned())
            .unwrap_or_default()
    }

    fn fsharp(&self, unit: usize, r: &Ref) -> Option<(&'a str, &'a Symbol, RefKind, &'static str)> {
        let u = &self.units[unit];
        // Namespaces and modules whose declarations are visible without
        // qualification: those enclosing the reference and those opened in
        // its scope.
        let mut visible = BTreeSet::new();
        for scope in self.fsharp_scopes(unit, r.offset) {
            // `module A.B` and `namespace A.B` also enclose `A`.
            let mut name = scope;
            loop {
                visible.insert(name.to_owned());
                match name.rsplit_once('.') {
                    Some((parent, _)) => name = parent,
                    None => break,
                }
            }
        }
        for import in &u.facts.imports {
            if import.scope.contains(&r.offset) {
                visible.extend(self.fsharp_open_name(unit, import));
            }
        }
        // The one namespace or module a qualifier names: as written, or
        // under a visible namespace or module. Two candidates decide nothing.
        let qualifier_module = |q: &str| {
            let mut found = BTreeSet::new();
            for name in
                std::iter::once(q.to_owned()).chain(visible.iter().map(|v| format!("{v}.{q}")))
            {
                if self.modules.contains_key(&(Family::FSharp, name.clone())) {
                    found.insert(name);
                }
            }
            (found.len() == 1).then(|| found.into_iter().next().unwrap())
        };
        // A declaration outside any namespace or module is visible in its file.
        let in_scope = |t: usize, module: &str| {
            if module.is_empty() {
                t == unit
            } else {
                visible.contains(module)
            }
        };
        let constructing = r.kind == RefKind::Construct;
        let mut candidates = Vec::new();
        {
            for (t, s) in self.named(&r.name, |t| self.units[t].family == Family::FSharp) {
                let kind_ok = if constructing {
                    s.kind == "field"
                } else {
                    s.kind == "type"
                };
                if !kind_ok {
                    continue;
                }
                // The module of the declaration and, for a union case, the
                // union type that qualifies it.
                let modules = self.fsharp_scopes(t, s.source_start_byte);
                let module = modules.last().copied().unwrap_or("");
                let union = if constructing {
                    match self.container(s) {
                        Some(c) => last(&c.name),
                        None => continue,
                    }
                } else {
                    ""
                };
                let q = r.qualifier.as_str();
                let qualified_ok = if q.is_empty() {
                    in_scope(t, module)
                } else if constructing && q == union {
                    // `Shape.Circle` needs the union type in scope.
                    in_scope(t, module)
                } else if let Some(module_part) = q
                    .strip_suffix(union)
                    .and_then(|m| m.strip_suffix('.'))
                    .filter(|_| constructing)
                {
                    // `Shapes.Shape.Circle`.
                    qualifier_module(module_part).as_deref() == Some(module)
                } else {
                    // `Shapes.Circle` or `Shapes.Base`.
                    qualifier_module(q).as_deref() == Some(module)
                };
                if qualified_ok {
                    candidates.push(s);
                }
            }
        }
        let target = Self::unique(candidates.into_iter())?;
        let from = if constructing {
            self.caller(unit, r.offset)?
        } else {
            self.owner(unit, r.offset, |s| s.kind == "type")?
                .id
                .as_str()
        };
        let resolution = if target.file_path == u.file.path.as_str() {
            "exact"
        } else {
            "import_resolved"
        };
        (from != target.id).then_some((from, target, r.kind, resolution))
    }

    // Haskell: modules, aliases and import lists.

    fn haskell(
        &self,
        unit: usize,
        imported: &[Vec<usize>],
        r: &Ref,
    ) -> Option<(&'a str, &'a Symbol, RefKind, &'static str)> {
        let u = &self.units[unit];
        let constructors = |units: &[usize], admits: &dyn Fn(&Symbol) -> bool| {
            Self::unique(
                self.named(&r.name, |t| units.contains(&t))
                    .map(|(_, s)| s)
                    .filter(|s| s.kind == "field" && admits(s)),
            )
        };
        // Whether a names list holds a constructor: by name, or as `T(..)`.
        let listed = |names: &[String], s: &Symbol| {
            let ty = self.container(s).map(|c| last(&c.name)).unwrap_or("");
            names.contains(&s.name) || names.contains(&format!("{ty}(..)"))
        };
        // The declaring module exports it, and the import list admits it.
        let admits = |import: &Import, t: usize, s: &Symbol| {
            let exported = self.units[t]
                .facts
                .exports
                .as_deref()
                .is_none_or(|names| listed(names, s));
            exported
                && match &import.names {
                    None => true,
                    Some(names) if import.hiding => !listed(names, s),
                    Some(names) => listed(names, s),
                }
        };
        let through = |accept: &dyn Fn(&Import) -> bool| {
            let mut found = Vec::new();
            for (import, targets) in u.facts.imports.iter().zip(imported) {
                if !accept(import) {
                    continue;
                }
                for &t in targets {
                    if let Some(s) = constructors(&[t], &|s| admits(import, t, s)) {
                        found.push(s);
                    }
                }
            }
            Self::unique(found.into_iter())
        };
        let (target, resolution) = if r.qualifier.is_empty() {
            if let Some(s) = constructors(&[unit], &|_| true) {
                (s, "exact")
            } else {
                (through(&|import| !import.qualified)?, "import_resolved")
            }
        } else if u.facts.module.as_deref() == Some(r.qualifier.as_str()) {
            (constructors(&[unit], &|_| true)?, "exact")
        } else {
            let q = r.qualifier.as_str();
            (
                through(&|import| {
                    import.alias.as_deref() == Some(q) || import.alias.is_none() && import.spec == q
                })?,
                "import_resolved",
            )
        };
        let from = r
            .owner
            .as_deref()
            .and_then(|owner| {
                self.symbols(unit)
                    .iter()
                    .find(|s| s.kind == "function" && s.name == owner && s.container_id.is_empty())
            })
            .map(|s| s.id.as_str())
            .or_else(|| self.caller(unit, r.offset))?;
        Some((from, target, r.kind, resolution))
    }

    // R: sourced files and S4 classes, which are global within a project.

    fn r_source(&self, unit: usize, spec: &str) -> Vec<usize> {
        let spec = spec.strip_prefix("./").unwrap_or(spec);
        if spec.starts_with('/') || spec.contains("://") {
            return Vec::new();
        }
        // source() reads relative to the working directory: the script's
        // own directory or one of its ancestors, the nearest first.
        let mut dir = directory(&self.units[unit].file.path);
        loop {
            let path = modules::clean(dir, spec);
            if let Some(&t) = self.paths.get(&(Family::R, path)) {
                return vec![t];
            }
            if dir.is_empty() {
                return Vec::new();
            }
            dir = directory(dir);
        }
    }

    /// The files a file sources, directly or through the files it sources.
    fn r_sourced(&self, unit: usize, imported: &[Vec<usize>]) -> BTreeSet<usize> {
        let mut seen = BTreeSet::new();
        let mut queue: Vec<usize> = imported.iter().flatten().copied().collect();
        while let Some(t) = queue.pop() {
            if t == unit || !seen.insert(t) {
                continue;
            }
            let target = &self.units[t];
            for import in target
                .facts
                .imports
                .iter()
                .filter(|i| i.kind == ImportKind::Path)
            {
                queue.extend(self.r_source(t, &import.spec));
            }
        }
        seen
    }

    fn r(
        &self,
        unit: usize,
        sourced: &BTreeSet<usize>,
        r: &Ref,
    ) -> Option<(&'a str, &'a Symbol, RefKind, &'static str)> {
        let kind = if r.kind == RefKind::Call {
            "function"
        } else {
            "class"
        };
        let named = |units: &dyn Fn(usize) -> bool| {
            Self::unique(
                self.named(&r.name, units)
                    .map(|(_, s)| s)
                    .filter(|s| s.kind == kind && s.container_id.is_empty()),
            )
        };
        // This file, then the files it sources, then (for S4 classes, which
        // are global within a project) one declaration anywhere.
        let (target, resolution) = if let Some(s) = named(&|t| t == unit) {
            (s, "exact")
        } else if let Some(s) = named(&|t| sourced.contains(&t)) {
            (s, "import_resolved")
        } else if r.kind == RefKind::Call {
            return None;
        } else {
            (
                named(&|t| t != unit && self.units[t].family == Family::R)?,
                "name_only",
            )
        };
        if r.kind == RefKind::Call && resolution == "exact" {
            // The ordinary call scan resolves calls within a file.
            return None;
        }
        let from = match r.kind {
            RefKind::Extends => self
                .owner(unit, r.offset, |s| s.kind == "class")?
                .id
                .as_str(),
            _ => self.caller(unit, r.offset)?,
        };
        (from != target.id).then_some((from, target, r.kind, resolution))
    }

    // Protocol Buffers: import paths, packages and nested scopes.

    fn proto_import(&self, unit: usize, spec: &str) -> Vec<usize> {
        if spec.starts_with('/') {
            return Vec::new();
        }
        let dir = directory(&self.units[unit].file.path);
        let relative = modules::clean(dir, spec);
        if let Some(&t) = self.paths.get(&(Family::Proto, relative)) {
            return vec![t];
        }
        // Otherwise the path is relative to an include root: one file whose
        // path ends with it on a directory boundary.
        match self.proto_suffixes.get(spec).map(Vec::as_slice) {
            Some(&[t]) => vec![t],
            _ => Vec::new(),
        }
    }

    /// This file, its imports, and what they publicly re-export.
    fn proto_visible(&self, unit: usize, imported: &[Vec<usize>]) -> BTreeSet<usize> {
        let mut visible = BTreeSet::from([unit]);
        let mut queue: Vec<usize> = imported.iter().flatten().copied().collect();
        while let Some(t) = queue.pop() {
            if visible.insert(t) {
                queue.extend(self.proto_public(t));
            }
        }
        visible
    }

    fn proto(
        &self,
        unit: usize,
        visible: &BTreeSet<usize>,
        r: &Ref,
    ) -> Option<(&'a str, &'a Symbol, RefKind, &'static str)> {
        let package = |t: usize| self.units[t].facts.module.as_deref().unwrap_or("");
        let full = |t: usize, s: &Symbol| {
            let p = package(t);
            if p.is_empty() {
                s.qualified_name.clone()
            } else {
                format!("{p}.{}", s.qualified_name)
            }
        };
        let lookup = |name: &str, units: &dyn Fn(usize) -> bool| {
            Self::unique(
                self.proto_types
                    .get(name)
                    .into_iter()
                    .flatten()
                    .filter(|(t, _)| units(*t))
                    .map(|(_, s)| *s),
            )
        };
        let from = match r.kind {
            RefKind::Field => self.owner(unit, r.offset, |s| s.kind == "message")?,
            _ => self.owner(unit, r.offset, |s| s.kind == "rpc")?,
        };
        // Search the enclosing scopes from the innermost outwards. A leading
        // dot names the type from the root.
        let mut scopes = Vec::new();
        if let Some(absolute) = r.name.strip_prefix('.') {
            scopes.push(absolute.to_owned());
        } else {
            // A field resolves from inside its message, an rpc from its package.
            let mut scope = if r.kind == RefKind::Field {
                full(unit, from)
            } else {
                package(unit).to_owned()
            };
            loop {
                scopes.push(if scope.is_empty() {
                    r.name.clone()
                } else {
                    format!("{scope}.{}", r.name)
                });
                if scope.is_empty() {
                    break;
                }
                scope = scope.rsplit_once('.').map_or("", |s| s.0).to_owned();
            }
        }
        for name in &scopes {
            if let Some(target) = lookup(name, &|t| visible.contains(&t)) {
                return Some((from.id.as_str(), target, r.kind, "import_resolved"));
            }
        }
        // A type an unresolved import may declare stays undecided: a match
        // elsewhere in the workspace is not the file protoc would read.
        None
    }

    fn proto_public(&self, unit: usize) -> Vec<usize> {
        self.units[unit]
            .facts
            .imports
            .iter()
            .filter(|i| i.public)
            .flat_map(|i| self.proto_import(unit, &i.spec))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every relation from this pass and the ordinary passes, other than
    /// DEFINES and CONTAINS, as "from TYPE to".
    fn edges(language: &str, full: bool, files: &[(&str, &str)]) -> Vec<String> {
        let mut inv = Inventory {
            full,
            key: "local/unit".into(),
            files: files
                .iter()
                .map(|(path, text)| File {
                    id: format!("file:{path}"),
                    path: (*path).into(),
                    language: language.into(),
                    content: text.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut names = HashMap::new();
        for file in &inv.files {
            names.insert(file.id.clone(), file.path.to_string());
            for symbol in &file.symbols {
                names.insert(symbol.id.clone(), symbol.qualified_name.clone());
            }
        }
        let mut rows = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if !matches!(r.kind.as_str(), "DEFINES" | "CONTAINS") {
                let to = names.get(&r.to_id).cloned().unwrap_or(r.to_id.clone());
                rows.push(format!("{} {} {to}", names[&r.from_id], r.kind));
            }
        });
        rows.sort();
        rows.dedup();
        rows
    }

    fn has(rows: &[String], edge: &str) -> bool {
        rows.iter().any(|r| r == edge)
    }

    #[test]
    fn protobuf_without_a_syntax_line_keeps_field_owners() {
        // The declaration pass parses a synthetic syntax line first; the
        // reference offsets must still land inside the authored messages.
        let rows = edges(
            "Protocol Buffers",
            true,
            &[(
                "legacy.proto",
                "package legacy;\nmessage A { optional B b = 1; }\nmessage B { required int32 n = 1; }\n",
            )],
        );
        assert!(has(&rows, "A USES_TYPE B"), "{rows:?}");
        assert!(!has(&rows, "B USES_TYPE B"), "{rows:?}");
    }

    #[test]
    fn protobuf_public_imports_are_transitive_and_plain_imports_are_not() {
        let files = [
            ("api/use.proto", "syntax = \"proto3\";\npackage api;\nimport \"api/facade.proto\";\nmessage Use { core.Money m = 1; core.Hidden h = 2; }\n"),
            ("api/facade.proto", "syntax = \"proto3\";\npackage api;\nimport public \"core/money.proto\";\nimport \"core/hidden.proto\";\n"),
            ("core/money.proto", "syntax = \"proto3\";\npackage core;\nmessage Money {}\n"),
            ("core/hidden.proto", "syntax = \"proto3\";\npackage core;\nmessage Hidden {}\n"),
        ];
        let rows = edges("Protocol Buffers", true, &files);
        assert!(has(&rows, "Use USES_TYPE Money"), "{rows:?}");
        assert!(!has(&rows, "Use USES_TYPE Hidden"), "{rows:?}");
        assert!(
            has(&rows, "api/use.proto IMPORTS api/facade.proto"),
            "{rows:?}"
        );
    }

    #[test]
    fn haskell_hiding_and_qualified_imports() {
        let files = [
            ("src/Shapes.hs", "module Shapes where\ndata Shape = Circle Double | Square Double\n"),
            ("src/Hide.hs", "module Hide where\nimport Shapes hiding (Circle)\nimport qualified Shapes as S\nhidden = Circle 1\nshown = Square 2\nqual = S.Circle 3\n"),
        ];
        let rows = edges("Haskell", false, &files);
        assert!(!has(&rows, "hidden CONSTRUCTS Shape.Circle"), "{rows:?}");
        assert!(has(&rows, "shown CONSTRUCTS Shape.Square"), "{rows:?}");
        assert!(has(&rows, "qual CONSTRUCTS Shape.Circle"), "{rows:?}");
    }

    #[test]
    fn clojure_refer_all_use_and_unreferred_names() {
        let files = [
            ("src/lib/core.clj", "(ns lib.core)\n(defn helper [] 1)\n(defrecord Box [v])\n"),
            ("src/a.clj", "(ns a (:require [lib.core :refer :all]))\n(defn run [] (helper) (->Box 1))\n"),
            ("src/b.clj", "(ns b (:use lib.core))\n(defn run [] (helper))\n"),
            ("src/c.clj", "(ns c (:require [lib.core :as l]))\n(defn unreferred [] (->Box 1))\n(defn aliased [] (l/->Box 2))\n"),
        ];
        let rows = edges("Clojure", false, &files);
        assert!(has(&rows, "run CALLS helper"), "{rows:?}");
        assert!(has(&rows, "src/b.clj IMPORTS src/lib/core.clj"), "{rows:?}");
        assert!(has(&rows, "run CONSTRUCTS Box"), "{rows:?}");
        assert!(has(&rows, "aliased CONSTRUCTS Box"), "{rows:?}");
        assert!(!has(&rows, "unreferred CONSTRUCTS Box"), "{rows:?}");
    }

    #[test]
    fn fsharp_opens_a_nested_module_and_ignores_an_unopened_one() {
        let files = [
            ("Lib.fs", "namespace Lib\nmodule Shapes =\n    type Shape =\n        | Dot\n        | Line of int\n"),
            ("Use.fs", "module Use\nopen Lib.Shapes\nlet make () = Line 1\n"),
            ("Other.fs", "module Other\nopen Lib\nlet unopened () = Line 2\nlet qualified () = Shapes.Line 3\n"),
        ];
        let rows = edges("F#", false, &files);
        assert!(has(&rows, "make CONSTRUCTS Shape.Line"), "{rows:?}");
        assert!(has(&rows, "Use.fs IMPORTS Lib.fs"), "{rows:?}");
        // `open Lib` does not open the module Lib.Shapes.
        assert!(!has(&rows, "unopened CONSTRUCTS Shape.Line"), "{rows:?}");
        assert!(has(&rows, "qualified CONSTRUCTS Shape.Line"), "{rows:?}");
    }

    /// The relations of one kind from a source symbol, with their target
    /// path, resolution, confidence and scope.
    fn detailed(language: &str, files: &[(&str, &str)], kind: &str) -> Vec<String> {
        let mut inv = Inventory {
            full: true,
            key: "local/unit".into(),
            files: files
                .iter()
                .map(|(path, text)| File {
                    id: format!("file:{path}"),
                    path: (*path).into(),
                    language: language.into(),
                    content: text.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut names = HashMap::new();
        for file in &inv.files {
            for symbol in &file.symbols {
                names.insert(
                    symbol.id.clone(),
                    format!("{}@{}", symbol.qualified_name, symbol.file_path.as_str()),
                );
            }
        }
        let mut rows = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == kind {
                rows.push(format!(
                    "{} -> {} {} {} {}",
                    names.get(&r.from_id).cloned().unwrap_or(r.from_id.clone()),
                    names.get(&r.to_id).cloned().unwrap_or(r.to_id.clone()),
                    r.resolution,
                    r.confidence,
                    r.relation_scope
                ));
            }
        });
        rows.sort();
        rows.dedup();
        rows
    }

    #[test]
    fn protobuf_visible_outer_scope_wins_over_an_unimported_inner_one() {
        // The import outside the workspace leaves the file with an undecided
        // import; that must not let an unimported inner-scope type win over
        // the imported outer one protoc would choose.
        let files = [
            ("billing/order.proto", "syntax = \"proto3\";\npackage acme.billing;\nimport \"acme/money.proto\";\nimport \"google/protobuf/timestamp.proto\";\nmessage Order { Money total = 1; }\n"),
            ("billing/money.proto", "syntax = \"proto3\";\npackage acme.billing;\nmessage Money {}\n"),
            ("acme/money.proto", "syntax = \"proto3\";\npackage acme;\nmessage Money {}\n"),
        ];
        assert_eq!(
            detailed("Protocol Buffers", &files, "USES_TYPE"),
            ["Order@billing/order.proto -> Money@acme/money.proto import_resolved 0.88 module"]
        );
    }

    #[test]
    fn protobuf_type_behind_an_unresolved_import_stays_undecided() {
        // `vendor/money.proto` names no workspace file; a same-named type
        // elsewhere is not the file protoc would read.
        let files = [
            ("api/use.proto", "syntax = \"proto3\";\npackage api;\nimport \"vendor/money.proto\";\nmessage Use { core.Money m = 1; }\n"),
            ("core/money.proto", "syntax = \"proto3\";\npackage core;\nmessage Money {}\n"),
        ];
        assert!(detailed("Protocol Buffers", &files, "USES_TYPE").is_empty());
    }

    #[test]
    fn fsharp_open_prefers_the_enclosing_namespace() {
        let files = [
            ("Global.fs", "module Lib\ntype G =\n    | X of int\n"),
            (
                "Outer.fs",
                "namespace Outer\nmodule Lib =\n    type T =\n        | X of int\n",
            ),
            ("Use.fs", "module Outer.Use\nopen Lib\nlet make () = X 1\n"),
        ];
        let rows = edges("F#", false, &files);
        assert!(has(&rows, "make CONSTRUCTS T.X"), "{rows:?}");
        assert!(!has(&rows, "make CONSTRUCTS G.X"), "{rows:?}");
        assert!(has(&rows, "Use.fs IMPORTS Outer.fs"), "{rows:?}");
    }

    #[test]
    fn haskell_export_lists_and_qualified_import_lists_hide_constructors() {
        let files = [
            ("src/Abstract.hs", "module Abstract (Shape, area) where\ndata Shape = Circle Double\narea :: Shape -> Double\narea _ = 0\n"),
            ("src/Shapes.hs", "module Shapes where\ndata Shape = Disc Double | Square Double\n"),
            ("src/Use.hs", "module Use where\nimport Abstract\nimport qualified Shapes as S (Shape(Square))\nhidden = Circle 1\nlisted = S.Square 2\nunlisted = S.Disc 3\n"),
        ];
        let rows = edges("Haskell", false, &files);
        assert!(!has(&rows, "hidden CONSTRUCTS Shape.Circle"), "{rows:?}");
        assert!(has(&rows, "listed CONSTRUCTS Shape.Square"), "{rows:?}");
        assert!(!has(&rows, "unlisted CONSTRUCTS Shape.Disc"), "{rows:?}");
    }

    #[test]
    fn clojure_only_exclude_empty_refer_and_private_vars() {
        let files = [
            ("src/lib/core.clj", "(ns lib.core)\n(defn helper [] 1)\n(defn other [] 2)\n(defn- secret [] 3)\n(defn ^:private hidden [] 4)\n"),
            ("src/only.clj", "(ns only (:use [lib.core :only [helper]]))\n(defn a [] (helper))\n(defn b [] (other))\n"),
            ("src/excl.clj", "(ns excl (:use [lib.core :exclude [helper]]))\n(defn c [] (helper))\n(defn d [] (other))\n"),
            ("src/none.clj", "(ns none (:require [lib.core :refer []]))\n(defn e [] (helper))\n"),
            ("src/all.clj", "(ns all (:require [lib.core :refer :all]))\n(defn f [] (secret) (hidden) (other))\n"),
            ("src/destructure.clj", "(ns destructure (:require [lib.core :refer [helper]]))\n(defn g [{:keys [helper]}] (helper))\n(defn h [[helper]] (helper))\n"),
        ];
        let rows = edges("Clojure", false, &files);
        for edge in ["a CALLS helper", "d CALLS other", "f CALLS other"] {
            assert!(has(&rows, edge), "{edge}: {rows:?}");
        }
        for edge in [
            "b CALLS other",
            "c CALLS helper",
            "e CALLS helper",
            "f CALLS secret",
            "f CALLS hidden",
            "g CALLS helper",
            "h CALLS helper",
        ] {
            assert!(!has(&rows, edge), "{edge}: {rows:?}");
        }
    }

    #[test]
    fn r_local_function_shadows_a_sourced_one() {
        let files = [
            ("R/util.R", "helper <- function(x) x\n"),
            ("R/run.R", "source(\"R/util.R\")\nlocal_only <- function() {\n  helper <- function(y) y * 2\n  helper(1)\n}\nuses <- function() helper(2)\n"),
        ];
        let rows = detailed("R", &files, "CALLS");
        assert!(
            rows.iter()
                .any(|r| r.starts_with("uses@R/run.R -> helper@R/util.R ")),
            "{rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.starts_with("local_only@R/run.R -> helper@R/util.R ")),
            "{rows:?}"
        );
    }

    #[test]
    fn protobuf_include_path_that_two_files_end_with_is_undecided() {
        let files = [
            (
                "a/use.proto",
                "syntax = \"proto3\";\npackage a;\nimport \"common/money.proto\";\n",
            ),
            ("x/common/money.proto", "syntax = \"proto3\";\npackage x;\n"),
            ("y/common/money.proto", "syntax = \"proto3\";\npackage y;\n"),
        ];
        let rows = edges("Protocol Buffers", true, &files);
        assert!(
            has(
                &rows,
                "a/use.proto IMPORTS external:import:common/money.proto"
            ),
            "{rows:?}"
        );
    }

    #[test]
    fn fsharp_qualifier_resolves_through_the_opened_namespace_only() {
        let files = [
            ("A.fs", "namespace A\nmodule Shapes =\n    type Circle(r: int) =\n        member this.R = r\n"),
            ("B.fs", "namespace B\nmodule Shapes =\n    type Shape =\n        | Circle of int\n"),
            ("UseA.fs", "module UseA\nopen A\nlet viaA () = Shapes.Circle(1)\n"),
            ("UseB.fs", "module UseB\nopen B\nlet viaB () = Shapes.Circle 1\n"),
            ("UseNone.fs", "module UseNone\nlet bare () = Shapes.Circle 1\n"),
        ];
        let rows = edges("F#", false, &files);
        assert!(has(&rows, "viaB CONSTRUCTS Shape.Circle"), "{rows:?}");
        assert!(!has(&rows, "viaA CONSTRUCTS Shape.Circle"), "{rows:?}");
        // `Shapes` alone names no visible module.
        assert!(!has(&rows, "bare CONSTRUCTS Shape.Circle"), "{rows:?}");
    }

    #[test]
    fn r_parameter_named_new_is_not_an_s4_construction() {
        let files = [
            ("R/classes.R", "setClass(\"Circle\", representation(r = \"numeric\"))\n"),
            ("R/run.R", "source(\"R/classes.R\")\nrun <- function(new) new(\"Circle\")\nmake <- function() new(\"Circle\")\n"),
        ];
        let rows = detailed("R", &files, "CONSTRUCTS");
        assert_eq!(
            rows,
            ["make@R/run.R -> Circle@R/classes.R import_resolved 0.88 module"]
        );
    }

    #[test]
    fn r_class_outside_sourced_files_is_a_name_only_guess() {
        let files = [
            (
                "R/classes.R",
                "setClass(\"Circle\", representation(r = \"numeric\"))\n",
            ),
            ("R/run.R", "make <- function() new(\"Circle\")\n"),
        ];
        assert_eq!(
            detailed("R", &files, "CONSTRUCTS"),
            ["make@R/run.R -> Circle@R/classes.R name_only 0.68 workspace"]
        );
    }

    #[test]
    fn clojure_bindings_shadow_constructor_spellings_and_multi_arity_parameters() {
        let files = [
            ("src/lib/core.clj", "(ns lib.core)\n(defn unit [] 1)\n(defrecord Circle [r])\n"),
            ("src/use.clj", "(ns use (:require [lib.core :refer [unit ->Circle]]))\n(defn make [->Circle] (->Circle 1))\n(defn arity ([unit] (unit)) ([a unit] (unit)))\n(defn doc \"d\" {:a 1} [unit] (unit))\n(defn real [] (unit) (->Circle 2))\n"),
        ];
        let rows = edges("Clojure", false, &files);
        assert!(has(&rows, "real CALLS unit"), "{rows:?}");
        assert!(has(&rows, "real CONSTRUCTS Circle"), "{rows:?}");
        assert!(!has(&rows, "make CONSTRUCTS Circle"), "{rows:?}");
        assert!(!has(&rows, "arity CALLS unit"), "{rows:?}");
        assert!(!has(&rows, "doc CALLS unit"), "{rows:?}");
    }

    #[test]
    fn clojure_deeply_nested_prefix_lists_stay_bounded() {
        // Each level is a prefix list; walking them must not recurse.
        let depth = 20_000;
        let source = format!(
            "(ns deep (:require {}x{}))\n(defn f [] 1)\n",
            "[a ".repeat(depth),
            "]".repeat(depth)
        );
        let rows = edges("Clojure", false, &[("src/deep.clj", &source)]);
        assert!(rows.iter().all(|r| !r.contains("CALLS")), "{rows:?}");
    }

    #[test]
    fn r_generic_beside_a_function_keeps_the_function_identity() {
        let mut inv = Inventory {
            key: "local/unit".into(),
            files: vec![File {
                id: "file:a.R".into(),
                path: "a.R".into(),
                language: "R".into(),
                content: b"greet <- function(x) x\nsetGeneric(\"greet\", function(x) standardGeneric(\"greet\"))\nsetGeneric(\"area\", function(s) standardGeneric(\"area\"))\n".to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let ids: Vec<_> = inv.files[0].symbols.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "local/unit:R:a.R:function:greet",
                "local/unit:R:a.R:function:area"
            ]
        );
    }

    #[test]
    fn r_sources_resolve_from_ancestors_and_parameters_shadow() {
        let files = [
            ("proj/R/util.R", "helper <- function(x) x + 1\n"),
            ("proj/scripts/run.R", "source(\"R/util.R\")\nrun <- function() helper(1)\nshadow <- function(helper) helper(2)\n"),
            ("proj/scripts/missing.R", "source(\"R/none.R\")\nlibrary(pkg, character.only = TRUE)\n"),
        ];
        let rows = edges("R", false, &files);
        assert!(
            has(&rows, "proj/scripts/run.R IMPORTS proj/R/util.R"),
            "{rows:?}"
        );
        assert!(has(&rows, "run CALLS helper"), "{rows:?}");
        assert!(!has(&rows, "shadow CALLS helper"), "{rows:?}");
        assert!(
            has(
                &rows,
                "proj/scripts/missing.R IMPORTS external:import:R/none.R"
            ),
            "{rows:?}"
        );
        assert!(
            !rows.iter().any(|r| r.contains("external:import:pkg")),
            "{rows:?}"
        );
    }
}
