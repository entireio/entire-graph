//! Resolve @ only against a unique defining core namespace, never an
//! unrelated Var named deref. Duplicate source trees are ambiguous.
use super::*;
use crate::syntax::call_sites::lisp_reader::Facts;
use std::cell::OnceCell;

#[derive(Default)]
pub(super) struct Index<'a> {
    clj: OnceCell<Option<&'a Symbol>>,
    cljs: OnceCell<Option<&'a Symbol>>,
}

impl<'a> Index<'a> {
    pub(super) fn emit(&self, inv: &'a Inventory, file: &File, emit: &mut dyn FnMut(Relation)) {
        let Some(facts) = Facts::get(&file.call_exclusions).filter(|f| !f.callers.is_empty())
        else {
            return;
        };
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
