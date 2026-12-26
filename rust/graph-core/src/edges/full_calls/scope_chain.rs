//! One scope chain for C#, Rust and Java import bindings, built from the syntax
//! tree: block locals, parameters and items first, then enclosing types or
//! modules (with C# partial parts and bases), and only then the file's
//! import bindings. An import binds a name only when no nearer scope
//! declares it.
use super::*;
use crate::syntax::lexical::{self, Scopes};
use crate::syntax::{same_name, same_path, spellings};
use std::rc::Rc;

impl Calls<'_> {
    /// The lexical scopes of a file, parsed on first use and cached on this
    /// source file's `Calls`. The cache lives only while that one file is
    /// resolved: another source file that reaches the same partial part or
    /// base type parses it again. `None` when the file cannot be parsed in
    /// time: callers then withhold the import binding rather than guess, and
    /// the parse failure is recorded.
    pub(in crate::edges) fn lexical(&self, path: &str) -> Option<Rc<Scopes>> {
        if let Some(found) = self.lexical.borrow().get(path) {
            return found.clone();
        }
        let file = if path == self.source.path {
            Some(self.source)
        } else {
            self.modules.file(path)
        };
        let scopes = file.and_then(|f| {
            let source = String::from_utf8_lossy(&f.content);
            match lexical::scopes(f, &source, self.scope_timeout) {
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
        self.lexical
            .borrow_mut()
            .insert(path.to_owned(), scopes.clone());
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

    /// How many inline modules enclose `at` in a Rust file.
    pub(in crate::edges) fn rust_module_depth(&self, path: &str, at: usize) -> usize {
        self.lexical(path).map_or(0, |scopes| {
            scopes.enclosing(at).filter(|c| c.module).count()
        })
    }
}
