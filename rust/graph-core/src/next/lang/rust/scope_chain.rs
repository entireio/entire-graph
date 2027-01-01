use super::*;

impl Calls<'_> {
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
