use super::*;
use crate::syntax::{same_name, same_path, spellings};

/// The lexical scopes of the C# files, shared by every source file's
/// `Calls` of one snapshot so each C# file is parsed at most once in the
/// relation phase, and the facts of all of them that a C# type-path lookup
/// reads (see `receivers::csharp`), read from those scopes on first use.
#[derive(Default)]
pub(in crate::edges) struct CsharpTrees<'a> {
    pub(in crate::edges) paths: Vec<&'a str>,
    pub(in crate::edges) lexical: LexicalCache,
    pub(in crate::edges) facts:
        std::cell::OnceCell<crate::edges::full_calls::receivers::CsharpFacts>,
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
}
