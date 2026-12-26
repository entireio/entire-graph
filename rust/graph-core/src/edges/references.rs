//! Protocol Buffers imports and type references read from each file's
//! syntax tree (`syntax::references`). A reference becomes an edge only when
//! exactly one declaration in exactly one file is reachable through the
//! file's own imports.
use super::*;
use crate::syntax::references::{facts, Facts, Ref, RefKind};
use std::collections::BTreeSet;

/// A type name, scope or reference longer than this is skipped by itself:
/// that one declaration or reference gets no edge, and the rest of the file
/// resolves as before.
const SCOPE_LIMIT: usize = 1024;

/// The most enclosing scopes a reference is searched through; a reference
/// nested deeper is skipped like one over `SCOPE_LIMIT`.
const DEPTH_LIMIT: usize = 32;

/// Finding each reference's owner scans the file's symbols, so a file whose
/// references times symbols exceed this gets no type edges.
const OWNER_BUDGET: usize = 50_000_000;

/// The files a file may visit while collecting what its imports make
/// visible; a file whose walk goes over this gets no type edges.
const WALK_BUDGET: usize = 4096;

struct Unit<'a> {
    file: &'a File,
    facts: Facts,
    /// The file each import names, or `None` when it names no single
    /// workspace file other than this one.
    targets: Vec<Option<usize>>,
}

struct Index<'a> {
    units: Vec<Unit<'a>>,
    /// Messages and enums by package-qualified name.
    types: HashMap<String, Vec<(usize, &'a Symbol)>>,
    /// Files by each path suffix that starts a component.
    suffixes: HashMap<&'a str, Vec<usize>>,
    paths: HashMap<String, usize>,
}

/// The relation a resolved reference gives.
fn relation(kind: RefKind) -> &'static str {
    match kind {
        RefKind::Field => "USES_TYPE",
        RefKind::Param => "PARAM_TYPE",
        RefKind::Return => "RETURNS_TYPE",
    }
}

/// Emits the relation of one resolved reference once.
fn emit_reference<'a>(
    file: &File,
    (from, to, kind): (&'a str, &'a Symbol, RefKind),
    r: &Ref,
    emitted: &mut HashSet<(&'a str, &'a str, &'static str)>,
    emit: &mut dyn FnMut(Relation),
) {
    let relation = relation(kind);
    if emitted.insert((from, to.id.as_str(), relation)) {
        emit(reference_relation(file, from, to, relation, r));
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

/// Emits one import's IMPORTS: always its external target, as the ordinary
/// import scan did, and the workspace file it names when there is one.
fn emit_import(
    file: &File,
    spec: &str,
    line: usize,
    target: Option<&File>,
    seen: &mut HashSet<String>,
    emit: &mut dyn FnMut(Relation),
) {
    let evidence = Evidence::new("import_statement", &file.path, line, line, spec);
    let external = format!("external:import:{spec}");
    if seen.insert(external.clone()) {
        emit(Relation {
            from_id: file.id.clone(),
            to_id: external,
            kind: "IMPORTS".into(),
            confidence: 0.8,
            reason: "import declaration matched by language-specific scanner".into(),
            relation_scope: "external".into(),
            resolution: "name_only".into(),
            target_kind: "external".into(),
            evidence: vec![evidence.clone()],
            ..Default::default()
        });
    }
    if let Some(target) = target.filter(|t| seen.insert(t.id.clone())) {
        emit(Relation {
            from_id: file.id.clone(),
            to_id: target.id.clone(),
            kind: "IMPORTS".into(),
            confidence: 0.95,
            reason: format!("{} import resolved to local file", file.language),
            relation_scope: "module".into(),
            resolution: "import_resolved".into(),
            target_kind: "file".into(),
            evidence: vec![evidence],
            ..Default::default()
        });
    }
}

fn budget_failure(file: &File) -> Diagnostic {
    Diagnostic {
        code: "E_PROTO_TYPE_BUDGET_EXCEEDED".into(),
        severity: "warning".into(),
        file_path: file.path.to_string(),
        effect_scope: "file".into(),
        effect_on_semantic_completeness: "Protocol Buffers type resolution exceeded a size or work budget; the skipped references, or with a work budget all of the file's field and rpc type relations, are omitted".into(),
        detail: "A type name or scope over 1024 bytes, or a reference nested over 32 scopes deep, was skipped, references times symbols exceeded 50 million, or an import walk exceeded 4096 files".into(),
        ..Default::default()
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

/// `package.name`, or `name` alone in the root package, when it fits in
/// `SCOPE_LIMIT`. The length is computed before any string is built, so
/// nothing over the limit is ever copied.
fn join(package: &str, name: &str) -> Option<String> {
    let separator = usize::from(!package.is_empty());
    if package.len() + separator + name.len() > SCOPE_LIMIT {
        return None;
    }
    Some(if package.is_empty() {
        name.to_owned()
    } else {
        format!("{package}.{name}")
    })
}

fn unique<'s>(mut candidates: impl Iterator<Item = &'s Symbol>) -> Option<&'s Symbol> {
    let first = candidates.next()?;
    candidates.all(|s| s.id == first.id).then_some(first)
}

/// Indexes a path, and each suffix of it that starts a component, for a unit.
fn register<'a>(
    paths: &mut HashMap<String, usize>,
    suffixes: &mut HashMap<&'a str, Vec<usize>>,
    path: &'a str,
    unit: usize,
) {
    paths.insert(path.to_owned(), unit);
    let starts = std::iter::once(0).chain(path.match_indices('/').map(|(at, _)| at + 1));
    for start in starts {
        suffixes.entry(&path[start..]).or_default().push(unit);
    }
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) -> Vec<Diagnostic> {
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
                targets: Vec::new(),
            })
        })
        .collect();
    if units.is_empty() {
        return Vec::new();
    }
    let mut paths = HashMap::new();
    let mut types: HashMap<_, Vec<_>> = HashMap::new();
    let mut suffixes: HashMap<_, Vec<_>> = HashMap::new();
    let mut oversized = HashSet::new();
    for (i, u) in units.iter().enumerate() {
        register(&mut paths, &mut suffixes, u.file.path.as_str(), i);
    }
    // A committed symlink the host validated names its target's unit, so an
    // import through the link counts that unit once beside any other
    // candidate; two different units still name none.
    let unit_of: HashMap<&str, usize> = units
        .iter()
        .enumerate()
        .map(|(i, u)| (u.file.path.as_str(), i))
        .collect();
    for (alias, target) in &inv.aliases {
        if let Some(&i) = unit_of.get(target.as_str()) {
            register(&mut paths, &mut suffixes, alias.as_str(), i);
        }
    }
    for (i, u) in units.iter().enumerate() {
        // A file whose package is unreadable offers no targets.
        if u.facts.opaque {
            continue;
        }
        for s in u
            .file
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "message" | "enum"))
        {
            // Only this declaration is left out; no lookup builds a name this
            // long, so nothing resolves past it either.
            match join(u.facts.module.as_deref().unwrap_or(""), &s.qualified_name) {
                Some(full) => types.entry(full).or_default().push((i, s)),
                None => {
                    oversized.insert(i);
                }
            }
        }
    }
    let mut index = Index {
        units,
        types,
        suffixes,
        paths,
    };
    // Each import is resolved once, before any file walks its imports.
    for i in 0..index.units.len() {
        let targets = index.units[i]
            .facts
            .imports
            .iter()
            .map(|import| index.import(i, &import.spec).filter(|&t| t != i))
            .collect();
        index.units[i].targets = targets;
    }
    let mut failures = Vec::new();
    for i in 0..index.units.len() {
        let u = &index.units[i];
        let mut seen = HashSet::new();
        for (import, target) in u.facts.imports.iter().zip(&u.targets) {
            let target = target.map(|t| index.units[t].file);
            emit_import(u.file, &import.spec, import.line, target, &mut seen, emit);
        }
        if !inv.full {
            continue;
        }
        let over = u.facts.refs.len().saturating_mul(u.file.symbols.len()) > OWNER_BUDGET;
        let Some((visible, uncertain)) = (!over).then(|| index.visible(i)).flatten() else {
            failures.push(budget_failure(u.file));
            continue;
        };
        // An import outside the workspace could declare any name that is not
        // fully qualified, and an unreadable package leaves the file's own
        // scope unknown: only a leading-dot name binds then.
        let uncertain = uncertain || u.facts.opaque;
        let mut emitted = HashSet::new();
        let mut skipped = oversized.contains(&i);
        for r in &u.facts.refs {
            if uncertain && !r.name.starts_with('.') {
                continue;
            }
            match index.resolve(i, &visible, r) {
                Ok(Some(resolved)) => emit_reference(u.file, resolved, r, &mut emitted, emit),
                Ok(None) => {}
                Err(Skipped) => skipped = true,
            }
        }
        if skipped {
            failures.push(budget_failure(u.file));
        }
    }
    failures
}

/// A reference skipped by a limit: its name, or a scope it is searched
/// through, is over `SCOPE_LIMIT`, or it is nested more than `DEPTH_LIMIT`
/// scopes deep.
struct Skipped;

impl<'a> Index<'a> {
    // Import paths, packages and nested scopes.

    /// The one file an import path names: relative to the importing file or
    /// to an include root, as a path suffix on a directory boundary. Two or
    /// more candidates name none.
    fn import(&self, unit: usize, spec: &str) -> Option<usize> {
        if spec.starts_with('/') {
            return None;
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
            1 => candidates.pop_first(),
            _ => None,
        }
    }

    /// This file, its imports, and what they publicly re-export, and
    /// whether any import among them names no single workspace file. `None`
    /// when the walk goes over its budget.
    fn visible(&self, unit: usize) -> Option<(BTreeSet<usize>, bool)> {
        let u = &self.units[unit];
        let mut uncertain = u.targets.iter().any(Option::is_none);
        let mut visible = BTreeSet::from([unit]);
        let mut queue: Vec<usize> = u.targets.iter().flatten().copied().collect();
        let mut work = queue.len();
        if work > WALK_BUDGET {
            return None;
        }
        while let Some(t) = queue.pop() {
            if !visible.insert(t) {
                continue;
            }
            let reached = &self.units[t];
            for (import, target) in reached.facts.imports.iter().zip(&reached.targets) {
                if !import.public {
                    continue;
                }
                work += 1;
                if work > WALK_BUDGET {
                    return None;
                }
                match target {
                    Some(next) => queue.push(*next),
                    None => uncertain = true,
                }
            }
        }
        Some((visible, uncertain))
    }

    fn resolve(
        &self,
        unit: usize,
        visible: &BTreeSet<usize>,
        r: &Ref,
    ) -> Result<Option<(&'a str, &'a Symbol, RefKind)>, Skipped> {
        if r.name.len() > SCOPE_LIMIT {
            return Err(Skipped);
        }
        let package = |t: usize| self.units[t].facts.module.as_deref().unwrap_or("");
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
            RefKind::Field => owner(self.units[unit].file, r.offset, |s| s.kind == "message"),
            _ => owner(self.units[unit].file, r.offset, |s| s.kind == "rpc"),
        };
        let Some(from) = from else {
            return Ok(None);
        };
        // Search the enclosing scopes from the innermost outwards. A leading
        // dot names the type from the root.
        let mut scopes = Vec::new();
        if let Some(absolute) = r.name.strip_prefix('.') {
            scopes.push(absolute.to_owned());
        } else {
            // A field resolves from inside its message, an rpc from its package.
            let base = if r.kind == RefKind::Field {
                join(package(unit), &from.qualified_name).ok_or(Skipped)?
            } else if package(unit).len() > SCOPE_LIMIT {
                return Err(Skipped);
            } else {
                package(unit).to_owned()
            };
            if base.split('.').count() > DEPTH_LIMIT {
                return Err(Skipped);
            }
            // No declaration over the limit is indexed, so one could hide
            // behind a candidate that long: stop rather than resolve to an
            // outer scope.
            let mut scope = base.as_str();
            loop {
                scopes.push(join(scope, &r.name).ok_or(Skipped)?);
                if scope.is_empty() {
                    break;
                }
                scope = scope.rsplit_once('.').map_or("", |s| s.0);
            }
        }
        for name in &scopes {
            if let Some(target) = lookup(name, &|t| visible.contains(&t)) {
                return Ok(Some((from.id.as_str(), target, r.kind)));
            }
        }
        Ok(None)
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

    #[test]
    fn protobuf_import_walk_over_its_budget_gives_no_type_edges_and_a_failure() {
        // A hub publicly re-exports more files than the walk may visit, so a
        // file importing it gets no type edges and a budget failure.
        let mut hub = String::from("syntax = \"proto3\";\nmessage T {}\n");
        for i in 0..WALK_BUDGET + 10 {
            hub.push_str(&format!("import public \"p{i}.proto\";\n"));
        }
        let reader = "syntax = \"proto3\";\nimport \"hub.proto\";\nmessage R { T t = 1; }\n";
        let failures = |files: &[(&str, &str)]| {
            let mut inv = Inventory {
                full: true,
                key: "local/unit".into(),
                files: files
                    .iter()
                    .map(|(path, text)| File {
                        id: format!("file:{path}"),
                        path: (*path).into(),
                        language: "Protocol Buffers".into(),
                        content: text.as_bytes().to_vec(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            };
            crate::populate_with_options(&mut inv, 1, false);
            let mut rows = Vec::new();
            let failures = super::resolve(&inv, &mut |r| rows.push(r.kind));
            (rows, failures)
        };
        let (rows, failed) = failures(&[("hub.proto", hub.as_str()), ("r.proto", reader)]);
        assert!(!rows.iter().any(|k| k == "USES_TYPE"));
        assert!(failed
            .iter()
            .any(|f| f.code == "E_PROTO_TYPE_BUDGET_EXCEEDED" && f.file_path == "r.proto"));
        // Control: a hub within the budget re-exports to a reader that resolves.
        let small = "syntax = \"proto3\";\nmessage T {}\nimport public \"p0.proto\";\n";
        let rows = edges(
            "Protocol Buffers",
            true,
            &[
                ("hub.proto", small),
                ("p0.proto", "syntax = \"proto3\";\n"),
                ("r.proto", reader),
            ],
        );
        assert!(has(&rows, "R USES_TYPE T"), "{rows:?}");
    }

    /// The budget failures the pass reports, by file.
    fn budget_failures(files: &[(&str, &str)]) -> Vec<String> {
        let mut inv = Inventory {
            full: true,
            key: "local/unit".into(),
            files: files
                .iter()
                .map(|(path, text)| File {
                    id: format!("file:{path}"),
                    path: (*path).into(),
                    language: "Protocol Buffers".into(),
                    content: text.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        super::resolve(&inv, &mut |_| {})
            .into_iter()
            .filter(|f| f.code == "E_PROTO_TYPE_BUDGET_EXCEEDED")
            .map(|f| f.file_path)
            .collect()
    }

    #[test]
    fn protobuf_type_names_leave_comments_out() {
        let money = (
            "common/money.proto",
            "syntax = \"proto3\";\npackage /*p*/ common;\nmessage Money {}\n",
        );
        let order = |ty: &str| {
            format!("syntax = \"proto3\";\npackage shop;\nimport \"common/money.proto\";\nmessage Order {{ {ty} total = 1; }}\n")
        };
        for ty in ["common./*units*/Money", "common . Money", "common.Money"] {
            let src = order(ty);
            let rows = edges(
                "Protocol Buffers",
                true,
                &[("shop/order.proto", src.as_str()), money],
            );
            assert!(has(&rows, "Order USES_TYPE Money"), "{ty}: {rows:?}");
        }
    }

    #[test]
    fn protobuf_names_and_scopes_over_the_limit_give_no_edge_and_one_failure() {
        let file = |message: &str, ty: &str| {
            format!("syntax = \"proto3\";\npackage a;\nmessage T {{}}\nmessage {message} {{ {ty} t = 1; }}\n")
        };
        let count = |src: &str| {
            let files = [("a.proto", src)];
            let types = edges("Protocol Buffers", true, &files)
                .iter()
                .filter(|r| r.contains("USES_TYPE"))
                .count();
            (types, budget_failures(&files).len())
        };
        let short = "M".repeat(SCOPE_LIMIT - 10);
        let long = "M".repeat(SCOPE_LIMIT + 1);
        // Within the limit: one edge, no failure.
        assert_eq!(count(&file(&short, "T")), (1, 0));
        // An enclosing message scope over the limit.
        assert_eq!(count(&file(&long, "T")), (0, 1));
        // A type name over the limit.
        let name = format!("{}.T", vec!["a"; SCOPE_LIMIT / 2 + 1].join("."));
        assert_eq!(count(&file("M", &name)), (0, 1));
        // A package that is not a clean dotted name: the file offers no
        // targets and binds no name that is not fully qualified, and the
        // parser's own error is the only report.
        let opaque = file("M", "T").replace("package a;", "package a.;");
        assert_eq!(count(&opaque), (0, 0));
    }

    #[test]
    fn protobuf_oversized_declaration_is_skipped_by_itself() {
        // An unrelated message over the limit does not take p.T out of the
        // index, so `T` still names p.T and never the root-package T.
        let types =
            |extra: &str| format!("syntax = \"proto3\";\npackage p;\nmessage T {{}}\n{extra}");
        let consumer = "syntax = \"proto3\";\npackage p;\nimport \"types.proto\";\nimport \"root.proto\";\nmessage U { T t = 1; }\n";
        let root = ("root.proto", "syntax = \"proto3\";\nmessage T {}\n");
        for (extra, failures) in [
            (format!("message {} {{}}\n", "M".repeat(SCOPE_LIMIT + 1)), 1),
            (String::new(), 0),
        ] {
            let types = types(&extra);
            let files = [
                ("types.proto", types.as_str()),
                ("use.proto", consumer),
                root,
            ];
            let rows = detailed("Protocol Buffers", &files, "USES_TYPE");
            assert_eq!(
                rows,
                ["U@use.proto -> T@types.proto import_resolved 0.88 module"],
                "{extra:.20}"
            );
            assert_eq!(budget_failures(&files), vec!["types.proto"; failures]);
        }
    }

    #[test]
    fn protobuf_reference_nested_deeper_than_the_limit_gets_no_edge() {
        let nested = |depth: usize| {
            let mut src = String::from("syntax = \"proto3\";\nmessage T {}\n");
            for level in 0..depth {
                src.push_str(&format!("message N{level} {{\n"));
            }
            src.push_str("T t = 1;\n");
            src.push_str(&"}\n".repeat(depth));
            src
        };
        let uses = |depth: usize| {
            let src = nested(depth);
            let files = [("a.proto", src.as_str())];
            let types = edges("Protocol Buffers", true, &files)
                .into_iter()
                .filter(|r| r.contains("USES_TYPE"))
                .count();
            (types, budget_failures(&files).len())
        };
        assert_eq!(uses(3), (1, 0));
        assert_eq!(uses(DEPTH_LIMIT), (1, 0));
        // Deeper than the limit: no edge and the once-per-file failure.
        assert_eq!(uses(DEPTH_LIMIT + 1), (0, 1));
    }

    #[test]
    fn join_counts_the_separator_only_with_a_package() {
        let name = |len: usize| "M".repeat(len);
        assert_eq!(
            join("", &name(SCOPE_LIMIT)).map(|j| j.len()),
            Some(SCOPE_LIMIT)
        );
        assert_eq!(join("", &name(SCOPE_LIMIT + 1)), None);
        assert_eq!(
            join("p", &name(SCOPE_LIMIT - 2)).map(|j| j.len()),
            Some(SCOPE_LIMIT)
        );
        assert_eq!(join("p", &name(SCOPE_LIMIT - 1)), None);
    }

    #[test]
    fn protobuf_name_of_exactly_the_limit_without_a_package_resolves() {
        // With no package there is no separator: an rpc naming a 1024-byte
        // message resolves and nothing is reported; one byte more is skipped
        // and reported.
        let file = |len: usize| {
            let m = "M".repeat(len);
            format!("syntax = \"proto3\";\nmessage {m} {{}}\nservice S {{ rpc Get({m}) returns ({m}); }}\n")
        };
        for (len, expected) in [(SCOPE_LIMIT, (2, 0)), (SCOPE_LIMIT + 1, (0, 1))] {
            let src = file(len);
            let files = [("a.proto", src.as_str())];
            let types = edges("Protocol Buffers", true, &files)
                .iter()
                .filter(|r| r.contains("PARAM_TYPE") || r.contains("RETURNS_TYPE"))
                .count();
            assert_eq!((types, budget_failures(&files).len()), expected, "{len}");
        }
    }

    #[test]
    fn protobuf_import_through_a_symlink_counts_its_target_once() {
        let run = |files: &[(&str, &str)], aliases: &[(&str, &str)]| {
            let mut inv = Inventory {
                full: true,
                key: "local/unit".into(),
                files: files
                    .iter()
                    .map(|(path, text)| File {
                        id: format!("file:{path}"),
                        path: (*path).into(),
                        language: "Protocol Buffers".into(),
                        content: text.as_bytes().to_vec(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            };
            inv.aliases = aliases
                .iter()
                .map(|(link, target)| (link.to_string(), target.to_string()))
                .collect();
            crate::populate_with_options(&mut inv, 1, false);
            let mut rows = Vec::new();
            super::super::resolve(&inv, &mut |r| {
                if matches!(r.kind.as_str(), "IMPORTS" | "USES_TYPE") {
                    rows.push(format!("{} {} {}", r.from_id, r.kind, r.to_id));
                }
            });
            rows.sort();
            rows
        };
        let money = "syntax = \"proto3\";\npackage common;\nmessage Money {}\n";
        let user = (
            "api/use.proto",
            "syntax = \"proto3\";\npackage api;\nimport \"common/money.proto\";\nmessage U { common.Money m = 1; }\n",
        );
        let schema = ("schemas/money.proto", money);
        let mirror = ("mirror/common/money.proto", money);
        let link = [("common/money.proto", "schemas/money.proto")];
        let to = |row: &str| -> bool {
            row.starts_with("file:api/use.proto") && row.contains("mirror/")
        };
        // The link and an unrelated mirror name two different files: no
        // import of either and no type edge to the mirror.
        let rows = run(&[user, schema, mirror], &link);
        assert!(
            !rows
                .iter()
                .any(|r| to(r) || r.contains("IMPORTS file:schemas/")),
            "{rows:?}"
        );
        assert!(!rows.iter().any(|r| r.contains("USES_TYPE")), "{rows:?}");
        // The link alone resolves to its target.
        let rows = run(&[user, schema], &link);
        assert!(
            rows.contains(&"file:api/use.proto IMPORTS file:schemas/money.proto".to_owned()),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("USES_TYPE") && r.contains("schemas/money.proto")),
            "{rows:?}"
        );
        // Control: without the link, the mirror is the one file the path names.
        let rows = run(&[user, schema, mirror], &[]);
        assert!(
            rows.contains(&"file:api/use.proto IMPORTS file:mirror/common/money.proto".to_owned()),
            "{rows:?}"
        );
    }
}
