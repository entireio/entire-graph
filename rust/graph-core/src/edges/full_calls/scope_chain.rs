//! One scope chain for C#, Rust and Java import bindings, built from the syntax
//! tree: block locals, parameters and items first, then enclosing types or
//! modules (with C# partial parts and bases), and only then the file's
//! import bindings. An import binds a name only when no nearer scope
//! declares it.
use super::*;
use crate::syntax::lexical::{self, Scopes};
use crate::syntax::{same_name, same_path, spellings};
use std::rc::Rc;

/// The lexical scopes of the C# files, shared by every source file's
/// `Calls` of one snapshot so each C# file is parsed at most once in the
/// relation phase, and the facts of all of them that a C# type-path lookup
/// reads (see `receivers::csharp`), read from those scopes on first use.
#[derive(Default)]
pub(in crate::edges) struct CsharpTrees<'a> {
    pub(in crate::edges) paths: Vec<&'a str>,
    pub(in crate::edges) lexical: LexicalCache,
    pub(in crate::edges) facts: std::cell::OnceCell<super::receivers::CsharpFacts>,
}

impl<'a> CsharpTrees<'a> {
    pub(in crate::edges) fn new(inv: &'a Inventory) -> Self {
        Self {
            paths: inv
                .files
                .iter()
                .filter(|f| f.language == "C#")
                .map(|f| f.path.as_str())
                .collect(),
            ..Default::default()
        }
    }
}

impl Calls<'_> {
    /// Parse on first use. Rust and C# scopes are shared across source
    /// files in this snapshot. Java scopes live only for this caller file.
    /// A Rust timeout withholds the binding for this source only. The
    /// next source can retry, while the first diagnostic stays recorded.
    pub(in crate::edges) fn lexical(&self, path: &str) -> Option<Rc<Scopes>> {
        let file = if path == self.source.path {
            Some(self.source)
        } else {
            self.modules.file(path)
        };
        let rust = file.is_some_and(|f| f.language == "Rust");
        let cache = match file {
            Some(f) if f.language == "C#" => &self.csharp_trees.lexical,
            _ if rust => self.rust_lexical,
            _ => &self.local_lexical,
        };
        if let Some(found) = cache.borrow().get(path) {
            return found.clone();
        }
        if rust && self.local_lexical.borrow().contains_key(path) {
            return None;
        }
        let scopes = file.and_then(|f| {
            let source = String::from_utf8_lossy(&f.content);
            #[cfg(test)]
            parse_counter::count(path);
            #[cfg(test)]
            let starved = parse_counter::starved(path).then(|| (1, "1µs".to_owned()));
            #[cfg(test)]
            let budget = starved.as_ref().or(self.scope_timeout);
            #[cfg(not(test))]
            let budget = self.scope_timeout;
            match lexical::scopes(f, &source, budget) {
                Ok(scopes) => Some(Rc::new(scopes)),
                Err(mut d) => {
                    d.effect_on_semantic_completeness = "relation-phase scope parse failed; C# using static calls, Rust path calls through imports in this file, and Java static-import calls to its methods get no import-resolved edge, and C# calls through a nested type path such as Outer.Inner.Ping() get no edge".into();
                    self.scope_failures
                        .borrow_mut()
                        .entry(path.to_owned())
                        .or_insert(d);
                    None
                }
            }
        });
        let cache = if rust && scopes.is_none() {
            &self.local_lexical
        } else {
            cache
        };
        cache.borrow_mut().insert(path.to_owned(), scopes.clone());
        scopes
    }

    /// Whether a scope nearer than the file's imports declares `name` for a
    /// C# call in `from`: a local or parameter of the caller, or a member of
    /// a type that encloses it, in any partial part or base type.
    pub(in crate::edges) fn csharp_scope_declares(&self, from: &Symbol, name: &str) -> bool {
        let Some(scopes) = self.lexical(&from.file_path) else {
            return true;
        };
        if scopes.declares_in(name, &(from.source_start_byte..from.source_end_byte)) {
            return true;
        }
        // A type declared `@Foo` keeps the `@` in its symbol name; a name
        // may spell it either way.
        let types = |n: &str| {
            spellings(n)
                .into_iter()
                .flat_map(|n| self.global.get(n.as_str()).into_iter().flatten().copied())
                .filter(|s| is_type(s) && s.language == "C#")
        };
        // The enclosing types, innermost first, as type symbols of this file.
        let mut queue: Vec<&Symbol> = scopes
            .enclosing(from.source_start_byte)
            .filter(|c| !c.module)
            .filter_map(|c| {
                self.source.symbols.iter().find(|s| {
                    is_type(s)
                        && same_name(&s.name, &c.name)
                        && c.span.contains(&s.source_start_byte)
                })
            })
            .collect();
        queue.reverse();
        let mut seen = HashSet::new();
        while let Some(ty) = queue.pop() {
            if seen.len() > 64 || !seen.insert(ty.id.as_str()) {
                continue;
            }
            let path = self.type_imports.type_path(&ty.id);
            let same = |id: &str| {
                path.zip(self.type_imports.type_path(id))
                    .is_some_and(|(a, b)| same_path(a, b))
            };
            let parts = types(&ty.name).filter(|s| s.id == ty.id || same(&s.id));
            let parts: Vec<_> = parts.collect();
            for part in parts {
                let file = if part.file_path == self.source.path {
                    Some(self.source)
                } else {
                    self.modules.file(&part.file_path)
                };
                // A member of any part: the indexing pipeline may attach the
                // members of every partial declaration to one canonical part,
                // so compare the container's type path, not its id.
                let member_of_type =
                    |m: &Symbol| m.container_id == part.id || same(&m.container_id);
                if file.is_some_and(|f| {
                    f.symbols
                        .iter()
                        .any(|m| same_name(&m.name, name) && member_of_type(m))
                }) {
                    return true;
                }
                let Some(part_scopes) = self.lexical(&part.file_path) else {
                    return true;
                };
                if let Some(declared) = part_scopes.container(&part.name, part.source_start_byte) {
                    // Every member kind, read from the part's syntax tree:
                    // events, constants, delegates and nested types have no
                    // member symbol to find above.
                    if declared.members.iter().any(|m| same_name(&m.name, name)) {
                        return true;
                    }
                    // Every type named like a base's last segment.
                    for base in declared.bases.iter().filter_map(|b| b.last()) {
                        queue.extend(types(base));
                    }
                }
            }
        }
        false
    }

    /// Whether a block, item or inline module around a Rust call site at
    /// `at` declares `name` in the type and module namespace (a generic or
    /// a struct, enum, union, trait, type or module item).
    pub(in crate::edges) fn rust_scope_declares(&self, path: &str, name: &str, at: usize) -> bool {
        self.lexical(path)
            .is_none_or(|scopes| scopes.declares(name, at))
    }

    /// The name and start of the innermost inline module around `at` in a
    /// Rust file.
    pub(in crate::edges) fn rust_inline_module(
        &self,
        path: &str,
        at: usize,
    ) -> Option<(String, usize)> {
        let scopes = self.lexical(path)?;
        let module = scopes.enclosing(at).find(|c| c.module)?;
        Some((module.name.clone(), module.span.start))
    }

    /// How many inline modules enclose `at` in a Rust file.
    pub(in crate::edges) fn rust_module_depth(&self, path: &str, at: usize) -> usize {
        self.lexical(path).map_or(0, |scopes| {
            scopes.enclosing(at).filter(|c| c.module).count()
        })
    }
}

/// Test-only count of the relation phase's lexical parses, by path, on the
/// current thread, and the paths whose lexical parse gets a budget of one
/// microsecond, so a large file times out.
#[cfg(test)]
pub(in crate::edges) mod parse_counter {
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};

    thread_local! {
        static PARSES: RefCell<HashMap<String, usize>> = RefCell::default();
        static STARVED: RefCell<HashSet<String>> = RefCell::default();
    }

    pub(in crate::edges) fn starve(paths: &[&str]) {
        STARVED.with(|s| *s.borrow_mut() = paths.iter().map(|p| (*p).to_owned()).collect());
    }

    pub(in crate::edges) fn starved(path: &str) -> bool {
        STARVED.with(|s| s.borrow().contains(path))
    }

    pub(in crate::edges) fn count(path: &str) {
        PARSES.with(|p| *p.borrow_mut().entry(path.to_owned()).or_default() += 1);
    }

    /// The counts since the last call, which resets them.
    pub(in crate::edges) fn take() -> HashMap<String, usize> {
        PARSES.with(|p| std::mem::take(&mut *p.borrow_mut()))
    }
}
