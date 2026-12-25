//! Imports and cross-file references read from each file's syntax tree
//! (`syntax::references`). R and Protocol Buffers resolve here; F# resolves
//! in `fsharp` through the import and scope model it also uses for calls,
//! with the relation helpers below. A reference becomes an edge only when
//! exactly one declaration is visible under the language's scoping rules.
use super::*;
use crate::syntax::references::{of, Facts, ImportKind, Ref, RefKind};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Family {
    R,
    Proto,
}

fn family(language: &str) -> Option<Family> {
    Some(match language {
        "R" => Family::R,
        "Protocol Buffers" => Family::Proto,
        _ => return None,
    })
}

struct Unit<'a> {
    file: &'a File,
    family: Family,
    facts: &'a Facts,
}

struct Index<'a> {
    units: Vec<Unit<'a>>,
    /// Declarations by short name, with their unit.
    by_name: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
    /// Protocol Buffers messages and enums by package-qualified name.
    proto_types: HashMap<String, Vec<(usize, &'a Symbol)>>,
    /// Protocol Buffers files by each path suffix that starts a component.
    proto_suffixes: HashMap<&'a str, Vec<usize>>,
    paths: HashMap<(Family, String), usize>,
}

fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// The relations a resolved reference gives.
pub(super) fn kinds(kind: RefKind) -> &'static [&'static str] {
    match kind {
        RefKind::Call => &["CALLS"],
        RefKind::Construct => &["CONSTRUCTS"],
        RefKind::Extends => &["EXTENDS", "INHERITS"],
        RefKind::Implements => &["IMPLEMENTS"],
        RefKind::Field => &["USES_TYPE"],
        RefKind::Param => &["PARAM_TYPE"],
        RefKind::Return => &["RETURNS_TYPE"],
    }
}

/// Emits the relations of one resolved reference once each. Structural
/// relations belong to the full profile.
pub(super) fn emit_reference<'a>(
    file: &File,
    full: bool,
    (from, to, kind, resolution): (&'a str, &'a Symbol, RefKind, &str),
    r: &Ref,
    emitted: &mut HashSet<(&'a str, &'a str, &'static str)>,
    emit: &mut dyn FnMut(Relation),
) {
    for &relation in kinds(kind) {
        if !full && !matches!(relation, "CALLS" | "CONSTRUCTS") {
            continue;
        }
        if emitted.insert((from, to.id.as_str(), relation)) {
            emit(reference_relation(file, from, to, relation, resolution, r));
        }
    }
}

fn reference_relation(
    file: &File,
    from: &str,
    to: &Symbol,
    kind: &str,
    resolution: &str,
    r: &Ref,
) -> Relation {
    let local = to.file_path == file.path.as_str();
    let language = &file.language;
    let reason = match kind {
        "CALLS" => format!("{language} call resolved through its scope and imports"),
        "CONSTRUCTS" => format!("{language} construction resolved through its scope and imports"),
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

/// Emits one import's IMPORTS: to each other file it names, or to an
/// external target when it names none. An import that names only the file
/// itself emits nothing.
pub(super) fn emit_import(
    file: &File,
    spec: &str,
    line: usize,
    targets: &[&File],
    seen: &mut HashSet<String>,
    emit: &mut dyn FnMut(Relation),
) {
    let evidence = Evidence::new("import_statement", &file.path, line, line, spec);
    let own = targets.iter().any(|t| t.path == file.path);
    let others: Vec<_> = targets.iter().filter(|t| t.path != file.path).collect();
    if others.is_empty() {
        let id = format!("external:import:{spec}");
        if !own && seen.insert(id.clone()) {
            emit(Relation {
                from_id: file.id.clone(),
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
        return;
    }
    for target in others {
        if seen.insert(target.id.clone()) {
            emit(Relation {
                from_id: file.id.clone(),
                to_id: target.id.clone(),
                kind: "IMPORTS".into(),
                confidence: 0.95,
                reason: format!("{} import resolved to local file", file.language),
                relation_scope: "module".into(),
                resolution: "import_resolved".into(),
                target_kind: "file".into(),
                evidence: vec![evidence.clone()],
                ..Default::default()
            });
        }
    }
}

/// The innermost declaration in the file whose span holds `offset`.
pub(super) fn owner<'a>(
    file: &'a File,
    offset: usize,
    accept: impl Fn(&Symbol) -> bool,
) -> Option<&'a Symbol> {
    file.symbols
        .iter()
        .filter(|s| s.source_start_byte <= offset && offset < s.source_end_byte && accept(s))
        .min_by_key(|s| s.source_end_byte - s.source_start_byte)
}

/// The calling declaration, or the file for top-level code. As in the
/// ordinary call scan, code inside a type but outside its members has no
/// caller.
pub(super) fn caller(file: &File, offset: usize) -> Option<&str> {
    match owner(file, offset, |_| true) {
        None => Some(file.id.as_str()),
        Some(s) if matches!(s.kind.as_str(), "function" | "method" | "variable") => {
            Some(s.id.as_str())
        }
        Some(_) => None,
    }
}

pub(super) fn unique<'s>(mut candidates: impl Iterator<Item = &'s Symbol>) -> Option<&'s Symbol> {
    let first = candidates.next()?;
    candidates.all(|s| s.id == first.id).then_some(first)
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
                facts: of(f)?,
            })
        })
        .collect();
    if units.is_empty() {
        return;
    }
    let mut paths = HashMap::new();
    for (i, u) in units.iter().enumerate() {
        paths.insert((u.family, u.file.path.to_string()), i);
    }
    let mut by_name: HashMap<_, Vec<_>> = HashMap::new();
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
        proto_types,
        proto_suffixes,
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
        };
        let mut emitted = HashSet::new();
        for r in &u.facts.refs {
            let resolved = match u.family {
                Family::R => index.r(i, &reach, r),
                Family::Proto => index.proto(i, &reach, r),
            };
            if let Some(resolved) = resolved {
                emit_reference(u.file, inv.full, resolved, r, &mut emitted, emit);
            }
        }
    }
}

impl<'a> Index<'a> {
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
                (Family::R, _) => Vec::new(),
            };
            let files: Vec<&File> = targets.iter().map(|&t| self.units[t].file).collect();
            emit_import(u.file, &import.spec, import.line, &files, &mut seen, emit);
            out.push(targets.into_iter().filter(|&t| t != unit).collect());
        }
        out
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
        // R names are literal: `my.Circle` and `read.thing` are whole names,
        // not qualified ones, so match the declaration's full name.
        let named = |units: &dyn Fn(usize) -> bool| {
            unique(
                self.named(last(&r.name), units)
                    .map(|(_, s)| s)
                    .filter(|s| {
                        s.kind == kind && s.qualified_name == r.name && s.container_id.is_empty()
                    }),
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
            RefKind::Extends => owner(self.units[unit].file, r.offset, |s| s.kind == "class")?
                .id
                .as_str(),
            _ => caller(self.units[unit].file, r.offset)?,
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
            unique(
                self.proto_types
                    .get(name)
                    .into_iter()
                    .flatten()
                    .filter(|(t, _)| units(*t))
                    .map(|(_, s)| *s),
            )
        };
        let from = match r.kind {
            RefKind::Field => owner(self.units[unit].file, r.offset, |s| s.kind == "message")?,
            _ => owner(self.units[unit].file, r.offset, |s| s.kind == "rpc")?,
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
    fn fsharp_the_last_open_wins_for_a_qualified_call() {
        let files = [
            (
                "A.fs",
                "namespace A\nmodule Shapes =\n    let area (x: int) = x\n",
            ),
            (
                "B.fs",
                "namespace B\nmodule Shapes =\n    let area (x: int) = x + 1\n",
            ),
            (
                "Use.fs",
                "module Use\nopen A\nopen B\nlet run () = Shapes.area 1\n",
            ),
        ];
        let mut inv = Inventory {
            full: true,
            key: "local/unit".into(),
            files: files
                .iter()
                .map(|(path, text)| File {
                    id: format!("file:{path}"),
                    path: (*path).into(),
                    language: "F#".into(),
                    content: text.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut calls = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && r.from_id.ends_with(":run") {
                calls.push(r.to_id);
            }
        });
        assert_eq!(calls, ["local/unit:F#:B.fs:function:area"]);
    }

    #[test]
    fn r_nested_function_locals_do_not_hide_the_outer_new() {
        let files = [
            ("R/classes.R", "setClass(\"Circle\", representation(r = \"numeric\"))\n"),
            ("R/run.R", "source(\"R/classes.R\")\nmake <- function() {\n  nested <- function() { new <- function(...) NULL }\n  new(\"Circle\")\n}\nsuper_assigned <- function() {\n  inner <- function() { new <<- function(...) NULL }\n  new(\"Circle\")\n}\n"),
        ];
        let rows = detailed("R", &files, "CONSTRUCTS");
        assert_eq!(
            rows,
            ["make@R/run.R -> Circle@R/classes.R import_resolved 0.88 module"]
        );
    }

    #[test]
    fn fsharp_scope_and_open_reads_stay_bounded() {
        // A namespace of many components and many opens: the enclosing
        // chain and the opens read per reference are capped.
        let namespace = vec!["A"; 500].join(".");
        let opens = "open A\n".repeat(300);
        let lets = "let f () = A\n".repeat(300);
        let source = format!(
            "namespace {namespace}\n{opens}module M =\n    {}\n",
            lets.replace('\n', "\n    ")
        );
        let read = crate::syntax::references::facts("F#", source.as_bytes()).unwrap();
        let offset = source.len() - 2;
        assert!(crate::syntax::references::enclosing(&read, offset).len() <= 64);
        let rows = edges("F#", true, &[("Big.fs", &source)]);
        assert!(
            rows.iter().all(|r| !r.contains("CONSTRUCTS")),
            "{}",
            rows.len()
        );
    }

    #[test]
    fn fsharp_the_last_open_wins_for_an_unqualified_case() {
        let files = [
            (
                "A.fs",
                "namespace A\nmodule Shapes =\n    type K =\n        | Circle of int\n",
            ),
            (
                "B.fs",
                "namespace B\nmodule Shapes =\n    type T =\n        | Circle of int\n",
            ),
            (
                "Use.fs",
                "module Use\nopen A.Shapes\nopen B.Shapes\nlet make () = Circle 1\n",
            ),
        ];
        let rows = edges("F#", false, &files);
        assert!(has(&rows, "make CONSTRUCTS T.Circle"), "{rows:?}");
        assert!(!has(&rows, "make CONSTRUCTS K.Circle"), "{rows:?}");
    }

    #[test]
    fn r_dotted_names_resolve_whole() {
        let files = [
            ("R/classes.R", "setClass(\"my.Base\", representation(\"VIRTUAL\"))\nsetClass(\"my.Circle\", contains = \"my.Base\")\nread.thing <- function(p) p\n"),
            ("R/run.R", "source(\"R/classes.R\")\nmake <- function() new(\"my.Circle\")\nuse <- function() read.thing(1)\nother <- function() new(\"Circle\")\n"),
        ];
        let constructs = detailed("R", &files, "CONSTRUCTS");
        assert_eq!(
            constructs,
            ["make@R/run.R -> my.Circle@R/classes.R import_resolved 0.88 module"]
        );
        let calls = detailed("R", &files, "CALLS");
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("use@R/run.R -> read.thing@R/classes.R ")),
            "{calls:?}"
        );
        let extends = detailed("R", &files, "EXTENDS");
        assert_eq!(
            extends,
            ["my.Circle@R/classes.R -> my.Base@R/classes.R exact 0.92 file"]
        );
    }

    #[test]
    fn r_nested_function_does_not_hide_a_top_level_generic() {
        let mut inv = Inventory {
            key: "local/unit".into(),
            files: vec![File {
                id: "file:a.R".into(),
                path: "a.R".into(),
                language: "R".into(),
                content: b"setGeneric(\"area\", function(s) standardGeneric(\"area\"))\nf <- function() {\n  area <- function(x) x\n  area(1)\n}\n".to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(
            inv.files[0]
                .symbols
                .iter()
                .any(|s| s.name == "area" && !s.local && s.signature.starts_with("setGeneric")),
            "{:?}",
            inv.files[0].symbols
        );
    }

    #[test]
    fn fsharp_calls_and_union_cases_share_one_qualifier_resolver() {
        let files = [
            ("A.fs", "namespace A\nmodule Shapes =\n    let area (x: int) = x\n    type K =\n        | Dot of int\n"),
            ("B.fs", "namespace B\nmodule Shapes =\n    let area (x: int) = x + 1\n    type K =\n        | Dot of int\n"),
            ("Use.fs", "module Use\nopen A\nlet run () = Shapes.area 1\nlet make () = Shapes.Dot 2\n"),
        ];
        let mut inv = Inventory {
            full: true,
            key: "local/unit".into(),
            files: files
                .iter()
                .map(|(path, text)| File {
                    id: format!("file:{path}"),
                    path: (*path).into(),
                    language: "F#".into(),
                    content: text.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut rows = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                rows.push(format!("{} {} {}", r.from_id, r.kind, r.to_id));
            }
        });
        let to = |kind: &str, name: &str| {
            rows.iter()
                .filter(|r| r.contains(&format!(":{name} {kind} ")))
                .map(|r| r.rsplit(' ').next().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            to("CALLS", "run"),
            ["local/unit:F#:A.fs:function:area"],
            "{rows:?}"
        );
        assert_eq!(
            to("CONSTRUCTS", "make"),
            ["local/unit:F#:A.fs:field:K.Dot"],
            "{rows:?}"
        );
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
