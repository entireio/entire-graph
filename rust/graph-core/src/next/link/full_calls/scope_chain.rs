//! One scope chain for C#, Rust and Java import bindings, built from the syntax
//! tree: block locals, parameters and items first, then enclosing types or
//! modules (with C# partial parts and bases), and only then the file's
//! import bindings. An import binds a name only when no nearer scope
//! declares it.
use super::*;
use crate::syntax::lexical::{self, Scopes};
use std::sync::Arc;

#[path = "../../lang/dotnet/scope_chain.rs"]
mod csharp;
pub(in crate::edges) use csharp::CsharpTrees;
#[path = "../../lang/rust/scope_chain.rs"]
mod rust_scopes;

impl Calls<'_> {
    /// Parse on first use. Rust and C# scopes are shared across source
    /// files in this snapshot. Java scopes live only for this caller file.
    /// A Rust timeout withholds the binding for this source only. The
    /// next source can retry, while the first diagnostic stays recorded.
    pub(in crate::edges) fn lexical(&self, path: &str) -> Option<Arc<Scopes>> {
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
            match lexical::shared(f, &source, budget) {
                Ok(scopes) => Some(scopes),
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
}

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
