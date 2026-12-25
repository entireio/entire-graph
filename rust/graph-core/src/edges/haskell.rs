//! Haskell applications, module qualifiers, and imports.
use super::*;
use std::collections::BTreeSet;

use crate::syntax::references::{of, Facts, Import, Ref, RefKind};

/// Whether a qualifier names this import: its alias or its module name.
fn qualifies(import: &Import, qualifier: &str) -> bool {
    import.alias.as_deref() == Some(qualifier) || import.spec == qualifier
}

/// The top-level declaration a reference sits in.
fn owner_of<'a>(file: &'a File, r: &Ref) -> Option<&'a str> {
    r.owner
        .as_deref()
        .and_then(|owner| {
            file.symbols
                .iter()
                .find(|s| s.kind == "function" && s.name == owner && s.container_id.is_empty())
        })
        .map(|s| s.id.as_str())
        .or_else(|| super::references::caller(file, r.offset))
}

/// What a constructor reference resolved to.
enum Outcome<'a> {
    Resolved((&'a str, &'a Symbol, RefKind, &'static str)),
    /// A qualifier names an imported module that declares no such
    /// constructor and re-exports nothing: a same-named one elsewhere is not
    /// the one used.
    Withheld(&'a str),
    Undecided,
}

/// The files that declare each module, by the module header in their
/// syntax tree.
#[derive(Default)]
pub(super) struct Modules<'a> {
    files: HashMap<&'a str, Vec<&'a File>>,
}

impl<'a> Modules<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        let mut modules = Self::default();
        for f in inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language == "Haskell")
        {
            if let Some(module) = of(f).and_then(|facts| facts.module.as_deref()) {
                modules.files.entry(module).or_default().push(f);
            }
        }
        modules
    }
}

/// A file's imports, each with the files that declare the imported module.
/// Calls and constructors resolve through this one model.
pub(super) struct Imports<'a> {
    facts: Option<&'a Facts>,
    imports: Vec<(&'a Import, Vec<&'a File>)>,
}

impl<'a> Imports<'a> {
    pub fn new(file: &'a File, modules: &Modules<'a>) -> Self {
        let facts = of(file);
        let imports = facts
            .into_iter()
            .flat_map(|facts| facts.imports.iter())
            .map(|i| {
                let files = modules
                    .files
                    .get(i.spec.as_str())
                    .cloned()
                    .unwrap_or_default();
                (i, files)
            })
            .collect();
        Self { facts, imports }
    }

    fn declares(files: &[&File], to: &Symbol) -> bool {
        files.iter().any(|f| f.path == to.file_path.as_str())
    }

    /// Named in an unqualified import's list.
    fn named(&self, name: &str, to: &Symbol) -> bool {
        self.imports.iter().any(|(i, files)| {
            !i.qualified
                && !i.hiding
                && i.names
                    .as_ref()
                    .is_some_and(|n| n.iter().any(|n| n == name))
                && Self::declares(files, to)
        })
    }

    /// Brought by an unqualified import without a list, or one that does
    /// not hide it.
    fn open(&self, name: &str, to: &Symbol) -> bool {
        self.imports.iter().any(|(i, files)| {
            !i.qualified
                && match &i.names {
                    None => true,
                    Some(names) => i.hiding && !names.iter().any(|n| n == name),
                }
                && Self::declares(files, to)
        })
    }

    /// Reached through a qualifier: the import's alias or module name.
    fn qualified(&self, qualifier: &str, to: &Symbol) -> bool {
        self.imports
            .iter()
            .any(|(i, files)| qualifies(i, qualifier) && Self::declares(files, to))
    }

    pub fn scan(
        &self,
        from: &Symbol,
        block: &str,
        global: &ByName,
        emit: &mut dyn FnMut(Relation),
    ) {
        if from.kind != "function" {
            return;
        }
        let masked = re!(r#"(?s)\{-.*?-\}|--[^\n]*|"(?:\\.|[^"\\])*""#).replace_all(
            block,
            |c: &regex::Captures| if c[0].starts_with('"') { "\"\"" } else { " " },
        );
        let Some((head, body)) = masked.split_once('=') else {
            return;
        };
        let ident = re!(r"\b[a-z_][A-Za-z0-9_']*");
        let mut bound: HashSet<_> = ident.find_iter(head).map(|m| m.as_str()).collect();
        for cap in re!(r"(?:\blet\s+|\\|\bwhere\s+|\bof\s+\{?\s*|[;{]\s*)([^;{}\n=]*?)(?:<-|->|=)")
            .captures_iter(body)
        {
            bound.extend(
                ident
                    .find_iter(cap.get(1).unwrap().as_str())
                    .map(|m| m.as_str()),
            );
        }
        let mut sites = BTreeSet::new();
        let mut callback = false;
        for cap in re!(r"\b((?:[A-Z][\w']*\.)*)([a-z_][\w']*)").captures_iter(body) {
            let m = cap.get(0).unwrap();
            let qualifier = cap.get(1).unwrap().as_str().trim_end_matches('.');
            let name = cap.get(2).unwrap().as_str();
            let before = &body[..m.start()];
            let after = &body[m.end()..];
            let skip = qualifier.is_empty() && bound.contains(name);
            let applied = application(before, after);
            if !skip && (applied || callback) {
                sites.insert((qualifier, name));
            }
            callback = !skip
                && applied
                && matches!(
                    name,
                    "all"
                        | "any"
                        | "filter"
                        | "find"
                        | "foldl"
                        | "foldl'"
                        | "foldr"
                        | "fmap"
                        | "map"
                        | "mapM"
                        | "mapM_"
                        | "sortOn"
                        | "traverse"
                        | "traverse_"
                )
                && !global.get(name).into_iter().flatten().any(|s| {
                    s.language == "Haskell" && matches!(s.kind.as_str(), "function" | "method")
                });
        }
        for (qualifier, name) in sites {
            let candidates = global.get(name).into_iter().flatten().filter(|s| {
                s.id != from.id
                    && s.language == "Haskell"
                    && matches!(s.kind.as_str(), "function" | "method")
            });
            for (priority,confidence,reason,scope,resolution) in [
                (0,0.92,"bare application resolved to same-file top-level binding","file","exact"),
                (1,0.86,"bare application named in an explicit import list, resolved to the imported module","module","import_resolved"),
                (2,0.80,"bare application resolved to a module imported unqualified","module","import_resolved"),
                (3,0.90,"qualified application resolved through import qualifier to defining module","module","exact")
            ] {
                if (priority==3)==qualifier.is_empty(){continue}
                let mut found=false;
                for to in candidates.clone(){
                    if match priority {
                        0=>to.file_path==from.file_path && to.kind=="function",
                        1=>self.named(name,to),
                        2=>self.open(name,to),
                        _=>self.qualified(qualifier,to),
                    }{
                        let mut r=resolved_call(from,to,confidence,reason,scope,resolution);
                        let detail=if qualifier.is_empty(){name.to_owned()}else{format!("{qualifier}.{name}")};
                        r.evidence.push(Evidence::symbol("call_site",from,&detail));
                        emit(r);
                        found=true;
                    }
                }
                if found{break}
            }
        }
    }
}

fn application(before: &str, after: &str) -> bool {
    let left = before.trim_end();
    let right = after.trim_start();
    if before.ends_with('\x60') && after.starts_with('\x60') {
        return true;
    }
    let word = left.rsplit(char::is_whitespace).next().unwrap_or("");
    if matches!(word, ">>=" | "&" | "." | ">=>" | "<=<") {
        return true;
    }
    if !before[left.len()..].contains('\n')
        && left.ends_with(|c: char| c.is_alphanumeric() || "_')]}".contains(c))
        && !matches!(
            word,
            "if" | "then" | "else" | "case" | "of" | "do" | "in" | "let" | "where"
        )
    {
        return false;
    }
    right.starts_with(|c: char| c.is_alphanumeric() || "_([\"'".contains(c))
        || matches!(
            right.split_whitespace().next(),
            Some("$" | "$!" | "." | "=<<" | "<$>" | "<$!>" | "<*>")
        )
}

/// IMPORTS for each import, and data constructors used in expressions,
/// through the same import model as calls.
pub(super) fn resolve(
    inv: &Inventory,
    modules: &Modules<'_>,
    decided: &mut super::references::Decided,
    emit: &mut dyn FnMut(Relation),
) {
    let mut constructors: HashMap<&str, Vec<&Symbol>> = HashMap::new();
    let mut by_id: HashMap<&str, &Symbol> = HashMap::new();
    let mut module_of: HashMap<&str, &Facts> = HashMap::new();
    let files: Vec<&File> = inv
        .files
        .iter()
        .filter(|f| !f.skip && f.language == "Haskell")
        .collect();
    for f in &files {
        if let Some(facts) = of(f) {
            module_of.insert(&f.path, facts);
        }
        for s in &f.symbols {
            by_id.insert(&s.id, s);
            if s.kind == "field" {
                constructors.entry(&s.name).or_default().push(s);
            }
        }
    }
    for f in files {
        let imports = Imports::new(f, modules);
        let Some(facts) = imports.facts else {
            continue;
        };
        let mut seen = HashSet::new();
        for (import, targets) in &imports.imports {
            // Two files declaring one module leave the import undecided.
            if targets.len() > 1 {
                continue;
            }
            super::references::emit_import(f, &import.spec, import.line, targets, &mut seen, emit);
        }
        // Type names in type positions: a constructor decision does not
        // stand for them.
        for t in &facts.types {
            if let Some(from) = owner_of(f, t) {
                decided.typed(from, &t.name);
            }
        }
        let mut emitted = HashSet::new();
        for r in &facts.refs {
            let resolved = constructor(f, facts, &imports, r, &constructors, &by_id, &module_of);
            match resolved {
                Outcome::Resolved(resolved) => super::references::emit_reference(
                    f,
                    inv.full,
                    resolved,
                    r,
                    &mut emitted,
                    decided,
                    emit,
                ),
                Outcome::Withheld(from) => decided.withheld(from, &r.name),
                Outcome::Undecided => {}
            }
        }
    }
}

fn constructor<'a>(
    file: &'a File,
    facts: &Facts,
    imports: &Imports<'a>,
    r: &Ref,
    constructors: &HashMap<&str, Vec<&'a Symbol>>,
    by_id: &HashMap<&str, &'a Symbol>,
    module_of: &HashMap<&str, &Facts>,
) -> Outcome<'a> {
    let named = constructors
        .get(r.name.as_str())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let local = || {
        super::references::unique(
            named
                .iter()
                .copied()
                .filter(|s| s.file_path == file.path.as_str()),
        )
    };
    // Whether a names list holds a constructor: by name, or as `T(..)`.
    let listed = |names: &[String], s: &Symbol| {
        let ty = by_id
            .get(s.container_id.as_str())
            .map(|c| c.name.rsplit('.').next().unwrap_or(&c.name))
            .unwrap_or("");
        names.contains(&s.name) || names.contains(&format!("{ty}(..)"))
    };
    // The declaring module exports it, and the import list admits it.
    let admits = |import: &Import, s: &Symbol| {
        let exported = module_of
            .get(s.file_path.as_str())
            .and_then(|facts| facts.exports.as_deref())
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
        for (import, files) in &imports.imports {
            if !accept(import) {
                continue;
            }
            for target in files {
                let in_file = named
                    .iter()
                    .copied()
                    .filter(|s| s.file_path == target.path.as_str() && admits(import, s));
                if let Some(s) = super::references::unique(in_file) {
                    found.push(s);
                }
            }
        }
        super::references::unique(found.into_iter())
    };
    let q = r.qualifier.as_str();
    let target = if q.is_empty() {
        local().or_else(|| through(&|import| !import.qualified))
    } else if facts.module.as_deref() == Some(q) {
        local()
    } else {
        through(&|import| qualifies(import, q))
    };
    let Some(from) = owner_of(file, r) else {
        return Outcome::Undecided;
    };
    match target {
        Some(target) => Outcome::Resolved((from, target, r.kind, "import_resolved")),
        None if !q.is_empty() => {
            // Decided only when every module the qualifier names is in the
            // workspace and exports nothing it does not declare: no
            // `module X` entry, and every listed name declared there.
            let declares = |t: &File, name: &str| {
                let name = name.strip_suffix("(..)").unwrap_or(name);
                t.symbols.iter().any(|s| s.name == name)
            };
            let closed_module = |t: &File| {
                module_of.get(t.path.as_str()).is_some_and(|facts| {
                    !facts.reexports
                        && facts
                            .exports
                            .as_deref()
                            .is_none_or(|names| names.iter().all(|n| declares(t, n)))
                })
            };
            let mut named = imports
                .imports
                .iter()
                .filter(|(i, _)| qualifies(i, q))
                .peekable();
            let closed = named.peek().is_some()
                && named
                    .all(|(_, files)| !files.is_empty() && files.iter().all(|t| closed_module(t)));
            if closed {
                Outcome::Withheld(from)
            } else {
                Outcome::Undecided
            }
        }
        None => Outcome::Undecided,
    }
}
