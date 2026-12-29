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
