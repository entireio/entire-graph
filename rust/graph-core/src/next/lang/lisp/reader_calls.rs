//! Resolve @ only against a unique defining core namespace, never an
//! unrelated Var named deref. Duplicate source trees are ambiguous.
use super::*;
use crate::syntax::call_sites::lisp_reader::Facts;
use std::cell::OnceCell;

#[derive(Default)]
pub(super) struct Index<'a> {
    imports: OnceCell<Imports<'a>>,
    clj: OnceCell<Option<&'a Symbol>>,
    cljs: OnceCell<Option<&'a Symbol>>,
}

impl<'a> Index<'a> {
    pub(super) fn emit(&self, inv: &'a Inventory, file: &File, emit: &mut dyn FnMut(Relation)) {
        let Some(facts) = Facts::get(&file.call_exclusions) else {
            return;
        };
        if let Some(m) = facts.module.as_deref().filter(|m| !m.calls.is_empty()) {
            let imports = self.imports.get_or_init(|| exports(inv));
            let callers: std::collections::HashMap<_, _> = file
                .symbols
                .iter()
                .filter(|f| f.kind == "function")
                .map(|f| (f.source_start_byte, f))
                .collect();
            for (offset, namespace, name) in &m.calls {
                let Some(&from) = callers.get(offset) else {
                    continue;
                };
                if let Some(Some(target)) = imports.get(&(namespace.as_str(), name.as_str())) {
                    emit(resolved_call(
                        from,
                        target,
                        0.95,
                        "call resolved to an explicitly imported namespace function",
                        "workspace",
                        "exact",
                    ));
                }
            }
        }
        if facts.callers.is_empty() {
            return;
        }
        let cache = match file.language.as_str() {
            "Clojure" => &self.clj,
            "ClojureScript" => &self.cljs,
            _ => return,
        };
        let Some(target) = cache.get_or_init(|| {
            let mut defs = inv
                .files
                .iter()
                .filter(|f| !f.skip && f.language == file.language)
                .filter_map(|f| {
                    let start = Facts::get(&f.call_exclusions)?.target?;
                    f.symbols.iter().find(|s| {
                        s.source_start_byte == start && s.name == "deref" && s.kind == "function"
                    })
                });
            let first = defs.next()?;
            defs.next().is_none().then_some(first)
        }) else {
            return;
        };
        for from in &file.symbols {
            if from.kind == "function"
                && facts.callers.binary_search(&from.source_start_byte).is_ok()
            {
                emit(resolved_call(
                    from,
                    target,
                    0.95,
                    "reader dereference resolved to the core namespace",
                    "workspace",
                    "exact",
                ));
            }
        }
    }
}

type Imports<'a> = std::collections::HashMap<(&'a str, &'a str), Option<&'a Symbol>>;

fn exports(inv: &Inventory) -> Imports<'_> {
    let mut found = Imports::default();
    for file in inv
        .files
        .iter()
        .filter(|f| !f.skip && f.language == "ClojureScript")
    {
        let Some(m) = Facts::get(&file.call_exclusions).and_then(|f| f.module.as_deref()) else {
            continue;
        };
        for s in &file.symbols {
            if s.kind == "function" && m.exports.binary_search(&s.name).is_ok() {
                found
                    .entry((m.namespace.as_str(), s.name.as_str()))
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(s));
            }
        }
    }
    found
}
