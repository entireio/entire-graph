//! Protocol Buffers imports and type references read from each file's
//! syntax tree (`syntax::references`). A reference becomes an edge only when
//! exactly one declaration in exactly one file is reachable through the
//! file's own imports.
use super::*;
use crate::syntax::references::{facts, Facts, Ref, RefKind};
use std::collections::BTreeSet;

/// A package or scope longer than this is not resolved against: each
/// declaration and each enclosing scope copies it. Imports still resolve.
const SCOPE_LIMIT: usize = 1024;

/// Finding each reference's owner scans the file's symbols, so a file whose
/// references times symbols exceed this gets no type edges.
const OWNER_BUDGET: usize = 50_000_000;

struct Unit<'a> {
    file: &'a File,
    facts: Facts,
}

impl Unit<'_> {
    fn long(&self) -> bool {
        self.facts
            .module
            .as_ref()
            .is_some_and(|m| m.len() > SCOPE_LIMIT)
    }
}

struct Index<'a> {
    units: Vec<Unit<'a>>,
    /// Messages and enums by package-qualified name.
    types: HashMap<String, Vec<(usize, &'a Symbol)>>,
    /// Files by each path suffix that starts a component.
    suffixes: HashMap<&'a str, Vec<usize>>,
    paths: HashMap<String, usize>,
}

/// The relations a resolved reference gives.
fn kinds(kind: RefKind) -> &'static [&'static str] {
    match kind {
        RefKind::Field => &["USES_TYPE"],
        RefKind::Param => &["PARAM_TYPE"],
        RefKind::Return => &["RETURNS_TYPE"],
    }
}

/// Emits the relations of one resolved reference once each.
fn emit_reference<'a>(
    file: &File,
    (from, to, kind): (&'a str, &'a Symbol, RefKind),
    r: &Ref,
    emitted: &mut HashSet<(&'a str, &'a str, &'static str)>,
    emit: &mut dyn FnMut(Relation),
) {
    for &relation in kinds(kind) {
        if emitted.insert((from, to.id.as_str(), relation)) {
            emit(reference_relation(file, from, to, relation, r));
        }
    }
}

fn reference_relation(file: &File, from: &str, to: &Symbol, kind: &str, r: &Ref) -> Relation {
    // A declaration in the same file needs no import to reach it.
    let (resolution, confidence, scope) = if to.file_path == file.path.as_str() {
        ("exact", 0.92, "file")
    } else {
        ("import_resolved", 0.88, "module")
    };
    Relation {
        from_id: from.to_owned(),
        to_id: to.id.clone(),
        kind: kind.into(),
        confidence,
        reason: format!(
            "{} type reference resolved through its scope and imports",
            file.language
        ),
        relation_scope: scope.into(),
        resolution: resolution.into(),
        target_kind: "symbol".into(),
        evidence: vec![Evidence::new(
            "type_reference",
            &file.path,
            r.line,
            r.line,
            &r.name,
        )],
        ..Default::default()
    }
}

/// Emits one import's IMPORTS: to each other file it names, or to an
/// external target when it names none. An import that names only the file
/// itself emits nothing.
fn emit_import(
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
fn owner<'a>(
    file: &'a File,
    offset: usize,
    accept: impl Fn(&Symbol) -> bool,
) -> Option<&'a Symbol> {
    file.symbols
        .iter()
        .filter(|s| s.source_start_byte <= offset && offset < s.source_end_byte && accept(s))
        .min_by_key(|s| s.source_end_byte - s.source_start_byte)
}

fn unique<'s>(mut candidates: impl Iterator<Item = &'s Symbol>) -> Option<&'s Symbol> {
    let first = candidates.next()?;
    candidates.all(|s| s.id == first.id).then_some(first)
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    // Type references are full-profile relations; the fast profile reads
    // imports only.
    let units: Vec<_> = inv
        .files
        .iter()
        .filter(|f| !f.skip)
        .filter_map(|f| {
            Some(Unit {
                file: f,
                facts: facts(&f.language, &f.content)?,
            })
        })
        .collect();
    if units.is_empty() {
        return;
    }
    let mut paths = HashMap::new();
    let mut types: HashMap<_, Vec<_>> = HashMap::new();
    let mut suffixes: HashMap<_, Vec<_>> = HashMap::new();
    for (i, u) in units.iter().enumerate() {
        let path = u.file.path.as_str();
        paths.insert(path.to_owned(), i);
        let starts = std::iter::once(0).chain(path.match_indices('/').map(|(at, _)| at + 1));
        for start in starts {
            suffixes.entry(&path[start..]).or_default().push(i);
        }
        if u.long() {
            continue;
        }
        for s in u
            .file
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "message" | "enum"))
        {
            let full = match u.facts.module.as_deref() {
                Some(package) if !package.is_empty() => format!("{package}.{}", s.qualified_name),
                _ => s.qualified_name.clone(),
            };
            types.entry(full).or_default().push((i, s));
        }
    }
    let index = Index {
        units,
        types,
        suffixes,
        paths,
    };
    for i in 0..index.units.len() {
        let imported = index.imports(i, emit);
        if !inv.full {
            continue;
        }
        let u = &index.units[i];
        if u.long() || u.facts.refs.len().saturating_mul(u.file.symbols.len()) > OWNER_BUDGET {
            continue;
        }
        let visible = index.visible(i, &imported);
        let uncertain = index.uncertain(&imported, &visible);
        let mut emitted = HashSet::new();
        for r in &u.facts.refs {
            // An import outside the workspace could declare any name that is
            // not fully qualified, so only a leading-dot name binds then.
            if uncertain && !r.name.starts_with('.') {
                continue;
            }
            if let Some(resolved) = index.resolve(i, &visible, r) {
                emit_reference(u.file, resolved, r, &mut emitted, emit);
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
            let targets = self.import(unit, &import.spec);
            let files: Vec<&File> = targets.iter().map(|&t| self.units[t].file).collect();
            // An import always reports its external target, as the ordinary
            // import scan did, beside the local file it names.
            emit_import(u.file, &import.spec, import.line, &[], &mut seen, emit);
            emit_import(u.file, &import.spec, import.line, &files, &mut seen, emit);
            out.push(targets.into_iter().filter(|&t| t != unit).collect());
        }
        out
    }

    // Import paths, packages and nested scopes.

    /// The one file an import path names: relative to the importing file or
    /// to an include root, as a path suffix on a directory boundary. Two or
    /// more candidates name none.
    fn import(&self, unit: usize, spec: &str) -> Vec<usize> {
        if spec.starts_with('/') {
            return Vec::new();
        }
        let dir = directory(&self.units[unit].file.path);
        let mut candidates: BTreeSet<usize> = self
            .paths
            .get(&modules::clean(dir, spec))
            .copied()
            .into_iter()
            .collect();
        candidates.extend(self.suffixes.get(spec).into_iter().flatten().copied());
        match candidates.len() {
            1 => candidates.into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// This file, its imports, and what they publicly re-export.
    fn visible(&self, unit: usize, imported: &[Vec<usize>]) -> BTreeSet<usize> {
        let mut visible = BTreeSet::from([unit]);
        let mut queue: Vec<usize> = imported.iter().flatten().copied().collect();
        while let Some(t) = queue.pop() {
            if visible.insert(t) {
                queue.extend(self.public(t));
            }
        }
        visible
    }

    /// Whether an import the file reads, or a public import of a file it
    /// reaches, names no single workspace file.
    fn uncertain(&self, imported: &[Vec<usize>], visible: &BTreeSet<usize>) -> bool {
        imported.iter().any(Vec::is_empty)
            || visible.iter().any(|&t| {
                self.units[t]
                    .facts
                    .imports
                    .iter()
                    .any(|i| i.public && self.import(t, &i.spec).is_empty())
            })
    }

    fn resolve(
        &self,
        unit: usize,
        visible: &BTreeSet<usize>,
        r: &Ref,
    ) -> Option<(&'a str, &'a Symbol, RefKind)> {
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
                self.types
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
            if scope.len() > SCOPE_LIMIT {
                return None;
            }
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
                return Some((from.id.as_str(), target, r.kind));
            }
        }
        None
    }

    fn public(&self, unit: usize) -> Vec<usize> {
        self.units[unit]
            .facts
            .imports
            .iter()
            .filter(|i| i.public)
            .flat_map(|i| self.import(unit, &i.spec))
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
    fn protobuf_unimported_inner_scope_type_never_wins() {
        // billing/money.proto is not imported, so its acme.billing.Money is
        // not visible: `Money` names the imported acme.Money. With an import
        // outside the workspace beside it, `Money` gets no edge at all.
        let files = [
            ("billing/order.proto", "syntax = \"proto3\";\npackage acme.billing;\nimport \"acme/money.proto\";\nmessage Order { Money total = 1; }\n"),
            ("billing/money.proto", "syntax = \"proto3\";\npackage acme.billing;\nmessage Money {}\n"),
            ("acme/money.proto", "syntax = \"proto3\";\npackage acme;\nmessage Money {}\n"),
        ];
        assert_eq!(
            detailed("Protocol Buffers", &files, "USES_TYPE"),
            ["Order@billing/order.proto -> Money@acme/money.proto import_resolved 0.88 module"]
        );
        let uncertain = files[0].1.replace(
            "import \"acme/money.proto\";\n",
            "import \"acme/money.proto\";\nimport \"google/protobuf/timestamp.proto\";\n",
        );
        let files = [
            ("billing/order.proto", uncertain.as_str()),
            files[1],
            files[2],
        ];
        assert!(detailed("Protocol Buffers", &files, "USES_TYPE").is_empty());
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
    fn protobuf_import_beside_the_file_and_under_a_root_is_undecided() {
        // `common/money.proto` from api/ names api/common/money.proto
        // relatively and common/money.proto from the root: two files, so
        // neither is imported and neither file's types resolve.
        let files = [
            (
                "api/use.proto",
                "syntax = \"proto3\";\nimport \"common/money.proto\";\nmessage U { Money m = 1; }\n",
            ),
            ("api/common/money.proto", "syntax = \"proto3\";\nmessage Money {}\n"),
            ("common/money.proto", "syntax = \"proto3\";\nmessage Money {}\n"),
        ];
        let rows = edges("Protocol Buffers", true, &files);
        assert!(
            has(
                &rows,
                "api/use.proto IMPORTS external:import:common/money.proto"
            ),
            "{rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.starts_with("api/use.proto IMPORTS") && !r.contains("external:")),
            "{rows:?}"
        );
        assert!(!rows.iter().any(|r| r.contains("USES_TYPE")), "{rows:?}");
        // With only the relative file, it is imported and its type resolves.
        let rows = edges("Protocol Buffers", true, &files[..2]);
        assert!(
            has(&rows, "api/use.proto IMPORTS api/common/money.proto"),
            "{rows:?}"
        );
        assert!(has(&rows, "U USES_TYPE Money"), "{rows:?}");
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
        // Neither candidate file is imported.
        assert!(
            !rows.iter().any(|r| r.starts_with("a/use.proto IMPORTS")
                && r.ends_with("/common/money.proto")
                && !r.contains("external:")),
            "{rows:?}"
        );
    }

    #[test]
    fn protobuf_package_longer_than_the_limit_is_not_resolved() {
        // Every reference copies the package once per enclosing scope, so a
        // very long one is not searched; its imports still report the file.
        let package = vec!["a"; 600].join(".");
        let src = format!(
            "syntax = \"proto3\";\npackage {package};\nimport \"b.proto\";\nmessage M {{ B b = 1; M m = 2; }}\n"
        );
        let files = [
            ("a.proto", src.as_str()),
            ("b.proto", "syntax = \"proto3\";\nmessage B {}\n"),
        ];
        let rows = edges("Protocol Buffers", true, &files);
        assert!(!rows.iter().any(|r| r.contains("USES_TYPE")), "{rows:?}");
        assert!(
            has(&rows, "a.proto IMPORTS external:import:b.proto"),
            "{rows:?}"
        );
        assert!(has(&rows, "a.proto IMPORTS b.proto"), "{rows:?}");
        // A package within the limit resolves.
        let short = src.replace(&package, "a.b");
        let files = [("a.proto", short.as_str()), files[1]];
        let rows = edges("Protocol Buffers", true, &files);
        assert!(has(&rows, "M USES_TYPE B"), "{rows:?}");
        assert!(has(&rows, "a.proto IMPORTS b.proto"), "{rows:?}");
    }

    #[test]
    fn protobuf_unresolved_import_leaves_names_that_are_not_fully_qualified() {
        // google/protobuf/timestamp.proto is outside the workspace and could
        // declare google.protobuf.Timestamp, so `Timestamp` gets no edge;
        // `.Timestamp` names the root declaration and still binds.
        let use_file = "syntax = \"proto3\";\npackage google.protobuf;\nimport \"google/protobuf/timestamp.proto\";\nimport \"time.proto\";\nmessage A { Timestamp t = 1; }\nmessage B { .Timestamp t = 1; }\n";
        let time = ("time.proto", "syntax = \"proto3\";\nmessage Timestamp {}\n");
        let rows = edges("Protocol Buffers", true, &[("a.proto", use_file), time]);
        assert!(!has(&rows, "A USES_TYPE Timestamp"), "{rows:?}");
        assert!(has(&rows, "B USES_TYPE Timestamp"), "{rows:?}");
        assert!(has(&rows, "a.proto IMPORTS time.proto"), "{rows:?}");
        // Control: without the unresolved import, `Timestamp` resolves.
        let resolved = use_file.replace("import \"google/protobuf/timestamp.proto\";\n", "");
        let rows = edges(
            "Protocol Buffers",
            true,
            &[("a.proto", resolved.as_str()), time],
        );
        assert!(has(&rows, "A USES_TYPE Timestamp"), "{rows:?}");
    }

    #[test]
    fn protobuf_unresolved_public_import_of_an_imported_file_is_uncertain_too() {
        let files = [
            (
                "a.proto",
                "syntax = \"proto3\";\nimport \"b.proto\";\nmessage A { B b = 1; }\n",
            ),
            (
                "b.proto",
                "syntax = \"proto3\";\nimport public \"missing.proto\";\nmessage B {}\n",
            ),
        ];
        let rows = edges("Protocol Buffers", true, &files);
        assert!(!has(&rows, "A USES_TYPE B"), "{rows:?}");
        let plain = files[1].1.replace("import public \"missing.proto\";\n", "");
        let rows = edges(
            "Protocol Buffers",
            true,
            &[files[0], ("b.proto", plain.as_str())],
        );
        assert!(has(&rows, "A USES_TYPE B"), "{rows:?}");
    }

    #[test]
    fn protobuf_file_over_the_owner_budget_gets_no_type_edges() {
        let many = |n: usize| {
            let mut src = String::from("syntax = \"proto3\";\nmessage T {}\n");
            for i in 0..n {
                src.push_str(&format!("message M{i} {{ T t = 1; }}\n"));
            }
            src
        };
        let big = many(8000);
        let rows = edges("Protocol Buffers", true, &[("a.proto", big.as_str())]);
        assert!(!rows.iter().any(|r| r.contains("USES_TYPE")));
        let small = many(10);
        let rows = edges("Protocol Buffers", true, &[("a.proto", small.as_str())]);
        assert!(has(&rows, "M0 USES_TYPE T"), "{rows:?}");
    }
}
