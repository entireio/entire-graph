//! Named ClojureScript imports. Keep only explicit :refer lists and
//! :as prefixes. Never infer a namespace from a filesystem suffix.
use super::{super::local_targets::Targets, forms};
use crate::syntax::{call_sites::lisp_reader::Module, Node};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct Names<'s> {
    aliases: HashMap<&'s str, &'s str>,
    named: HashMap<&'s str, &'s str>,
}

fn spelling(node: Node, src: &[u8]) -> Option<&str> {
    (node.ty() == b"sym_lit").then(|| node.text_str(src))
}

impl<'s> Names<'s> {
    fn read(ns: Node, src: &'s [u8]) -> Option<Self> {
        let mut names = Self::default();
        for clause in forms(ns).skip(2).filter(|n| n.ty() == b"list_lit") {
            let mut terms = forms(clause);
            if terms.next()?.text(src) != b":require" {
                continue;
            }
            for spec in terms.filter(|n| n.ty() == b"vec_lit") {
                let mut fields = forms(spec);
                let module = spelling(fields.next()?, src)?;
                while let Some(key) = fields.next() {
                    let value = fields.next()?;
                    match key.text(src) {
                        b":as" => {
                            if names
                                .aliases
                                .insert(spelling(value, src)?, module)
                                .is_some()
                            {
                                return None;
                            }
                        }
                        b":refer" if value.ty() == b"vec_lit" => {
                            for id in forms(value) {
                                if names.named.insert(spelling(id, src)?, module).is_some() {
                                    return None;
                                }
                            }
                        }
                        _ => return None,
                    }
                }
            }
        }
        Some(names)
    }

    fn collect(
        &self,
        owner: Node,
        src: &'s [u8],
        module: &mut Module,
        targets: &Targets<'_>,
        masks: &mut Vec<std::ops::Range<usize>>,
    ) {
        let mut candidates = Vec::new();
        let mut excluded = HashSet::new();
        let mut stack: Vec<_> = forms(owner).skip(2).collect();
        while let Some(n) = stack.pop() {
            match n.ty() {
                b"quoting_lit"
                | b"syn_quoting_lit"
                | b"var_quoting_lit"
                | b"read_cond_lit"
                | b"splicing_read_cond_lit"
                | b"tagged_or_ctor_lit" => continue,
                b"sym_lit" => {
                    // A bare name also used as a binding or value is
                    // ambiguous. Conservatively decline the entire owner.
                    let name = n.field(b"name").unwrap_or(n).text_str(src);
                    if self.named.contains_key(name) {
                        excluded.insert(name);
                    }
                }
                b"list_lit" => {
                    let mut list = forms(n);
                    let Some(head) = list.next() else { continue };
                    let Some(op) = spelling(head, src) else {
                        stack.extend(forms(n));
                        continue;
                    };
                    if matches!(
                        op,
                        "comment" | "quote" | "cljs.core/comment" | "clojure.core/comment"
                    ) {
                        continue;
                    }
                    if matches!(op, "letfn" | "letfn*" | "defn" | "defn-" | "defmacro") {
                        return;
                    }
                    let (spec, name, qualified) = if let Some((alias, name)) = op.split_once('/') {
                        (self.aliases.get(alias), name, true)
                    } else {
                        (self.named.get(op), op, false)
                    };
                    if let Some(&target) = spec {
                        // An explicit foreign alias is never the same-file
                        // function of the same spelling. Mask the opening
                        // parenthesis too, or an argument becomes a head.
                        if qualified
                            && target != module.namespace
                            && targets.get(name.as_bytes()).is_some()
                        {
                            masks.push(n.start()..head.end());
                        }
                        candidates.push((target, name, qualified));
                    }
                    stack.extend(list);
                    continue;
                }
                _ => {}
            }
            stack.extend(forms(n));
        }
        candidates.sort_unstable();
        candidates.dedup();
        for (ns, name, qualified) in candidates {
            if ns != module.namespace && (qualified || !excluded.contains(name)) {
                module
                    .calls
                    .push((owner.start(), ns.to_owned(), name.to_owned()));
            }
        }
    }
}

pub(super) fn collect(
    ns: Node,
    defs: &[Node],
    src: &[u8],
    targets: &Targets<'_>,
    masks: &mut Vec<std::ops::Range<usize>>,
) -> Option<Box<Module>> {
    let name = forms(ns).nth(1)?;
    let mut module = Module {
        namespace: name.field(b"name").unwrap_or(name).text_str(src).to_owned(),
        ..Default::default()
    };
    let mut names = Names::read(ns, src).unwrap_or_default();
    for &form in defs {
        let mut terms = forms(form);
        let head = terms.next()?;
        let id = terms.next()?;
        let name = id.field(b"name").unwrap_or(id).text_str(src);
        names.named.remove(name);
        // Explicitly public ordinary top-level DEFNs only. Metadata
        // maps can declare private Vars, so reject any private marker.
        let end = terms
            .find(|n| matches!(n.ty(), b"vec_lit" | b"list_lit"))
            .map_or(form.end(), |n| n.start());
        if head.text(src) == b"defn"
            && targets.get(name.as_bytes()) == Some(form.start())
            && !src[form.start()..end].windows(8).any(|s| s == b":private")
        {
            module.exports.push(name.to_owned());
        }
    }
    module.exports.sort_unstable();
    if !names.named.is_empty() || !names.aliases.is_empty() {
        for &owner in defs {
            names.collect(owner, src, &mut module, targets, masks);
        }
    }
    if module.exports.is_empty() && module.calls.is_empty() {
        None
    } else {
        Some(Box::new(module))
    }
}

#[test]
fn clojurescript_explicit_imports_avoid_shadows_data_and_private_exports() {
    let src = b"(ns demo (:require [a :as aa] [b :refer [convert]]))
(defn render [x] (aa/write (convert x)))
(defn shadow [convert] (convert 4))
(defn local [] (let [convert str] (convert 1)))
(defn quote-call [] '(convert 4))
(defn ^:private hidden [x] (aa/write x))
(defn- internal [x] x)
(defn- write [x] x)";
    let parsed = crate::syntax::parse("demo.cljs", "ClojureScript", src);
    let facts =
        crate::syntax::call_sites::lisp_reader::Facts::get(&parsed.call_exclusions).unwrap();
    let m = facts.module.as_ref().unwrap();
    assert!(parsed
        .call_exclusions
        .native()
        .iter()
        .any(|r| &src[r.clone()] == b"(aa/write"));
    assert_eq!(m.namespace, "demo");
    assert_eq!(m.exports, ["local", "quote-call", "render", "shadow"]);
    let pairs: Vec<_> = m
        .calls
        .iter()
        .map(|(_, key, name)| (key.as_str(), name.as_str()))
        .collect();
    assert_eq!(pairs, [("a", "write"), ("b", "convert"), ("a", "write")]);
}
