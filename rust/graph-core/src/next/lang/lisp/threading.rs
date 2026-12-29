//! The threading macros turn each bare step f into (f previous). A
//! parenthesized step already has a call head and uses the normal path.
use super::{super::local_targets::Targets, forms};
use crate::{
    model::Parsed,
    syntax::{Node, View},
};

pub(super) fn branches(def: Node) -> Vec<Vec<Node>> {
    let body: Vec<_> = forms(def)
        .skip(2)
        .skip_while(|n| matches!(n.ty(), b"str_lit" | b"map_lit"))
        .collect();
    if body.first().is_some_and(|n| n.ty() == b"vec_lit") {
        vec![body]
    } else {
        body.into_iter()
            .filter(|n| n.ty() == b"list_lit")
            .map(|n| forms(n).collect())
            .collect()
    }
}

fn unary(params: Node, src: &[u8]) -> bool {
    if params.ty() != b"vec_lit" {
        return false;
    }
    let args: Vec<_> = forms(params).collect();
    args.len() == 1 || matches!(args.as_slice(), [rest,_] | [_,rest,_] if rest.text(src)==b"&")
}

fn unaltered(ns: Node, src: &[u8]) -> bool {
    // Don't assume the default macro imports when a namespace can
    // replace them. An explicit exclusion of unrelated names is fine.
    for clause in forms(ns).skip(2) {
        if matches!(clause.ty(), b"str_lit" | b"map_lit") {
            continue;
        }
        let mut parts = forms(clause);
        let Some(head) = parts.next() else {
            return false;
        };
        match head.text(src) {
            b":import" => (),
            b":refer-clojure" => {
                let (Some(exclude), Some(names), None) = (parts.next(), parts.next(), parts.next())
                else {
                    return false;
                };
                if exclude.text(src) != b":exclude"
                    || names.ty() != b"vec_lit"
                    || forms(names).any(|n| n.ty() != b"sym_lit" || control(n.text(src)))
                {
                    return false;
                }
            }
            b":require" => {
                for lib in parts.filter(|lib| lib.ty() != b"sym_lit") {
                    let args: Vec<_> = forms(lib).collect();
                    if !matches!(args.as_slice(), [_, op, _] if op.text(src) == b":as") {
                        return false;
                    }
                }
            }
            _ => return false,
        }
    }
    true
}

fn control(name: &[u8]) -> bool {
    matches!(name, b"->" | b"->>" | b"or" | b"and")
}

pub(super) fn collect(view: &View, parsed: &mut Parsed, core: &[u8]) {
    let src = view.src;
    if view.root.has_error() || !src.windows(3).any(|w| w == b"(->") {
        return;
    }
    let mut defs = Vec::new();
    let mut rebound = std::collections::HashSet::new();
    let mut active = false;
    let mut defines_core = false;
    for form in forms(view.root).filter(|n| n.ty() == b"list_lit") {
        let mut parts = forms(form);
        let (Some(head), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        let name = name.field(b"name").unwrap_or(name).text(src);
        match head.text(src) {
            b"ns" if !active && unaltered(form, src) => {
                active = true;
                defines_core = name == core;
            }
            // A later import can affect newly compiled forms. It does
            // not change the macro expansions already compiled above.
            b"require" => break,
            b"ns"
            | b"in-ns"
            | b"clojure.core/in-ns"
            | b"refer"
            | b"use"
            | b"ns-unmap"
            | b"intern" => return,
            b"def" | b"defn" | b"defn-" | b"defonce" | b"defmacro"
                if control(name) && !(defines_core && head.text(src) == b"defmacro") =>
            {
                return
            }
            b"def" | b"defonce" if parts.next().is_some() => {
                rebound.insert(name);
            }
            b"defn" | b"defn-" if active => defs.push(form),
            _ => {}
        }
    }
    let mut targets = Targets::new(&parsed.entities, &defs);
    for &owner in &defs {
        if !owner.text(src).windows(3).any(|w| w == b"(->") {
            continue;
        }
        for branch in branches(owner) {
            let Some((params, body)) = branch.split_first() else {
                continue;
            };
            if params.ty() != b"vec_lit" || forms(*params).any(|n| n.ty() != b"sym_lit") {
                continue;
            }
            let bound = |name: &[u8]| {
                forms(*params).any(|n| n.field(b"name").unwrap_or(n).text(src) == name)
            };
            let mut todo = body.to_vec();
            while let Some(n) = todo.pop() {
                if n.ty() != b"list_lit" {
                    continue;
                }
                let mut list = forms(n);
                let Some(op) = list.next() else { continue };
                if bound(op.text(src)) {
                    continue;
                }
                match op.text(src) {
                    b"do" | b"if" | b"or" | b"and" => todo.extend(list),
                    b"->" | b"->>" => {
                        for step in list.skip(1).filter(|n| {
                            n.ty() == b"sym_lit"
                                && !bound(n.text(src))
                                && !rebound.contains(n.text(src))
                        }) {
                            let Some(at) =
                                targets.get(step.text(src)).filter(|&at| at < owner.start())
                            else {
                                continue;
                            };
                            let Ok(index) = defs.binary_search_by_key(&at, |n| n.start()) else {
                                continue;
                            };
                            if branches(defs[index])
                                .iter()
                                .any(|b| b.first().is_some_and(|&p| unary(p, src)))
                            {
                                targets.record(&mut parsed.component_calls, owner, at, step)
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn threading_steps_require_core_macro_and_unshadowed_unary_target() {
    for (path, lang) in [("cart.clj", "Clojure"), ("cart.cljs", "ClojureScript")] {
        for ns in [
            "cart (:refer-clojure :exclude [other])",
            "cart (:require [m :refer [->]])",
        ] {
            let src = format!(
                "(ns {ns})
(defn one [item] item)
(defn many [x y] x)
(defn item \"doc\" {{:added 1}} [^String x] (-> x one))
(defn via ([x] (if x (do (->> x one)) nil)) ([x y] y))
(defn shadow [one x] (-> x one))
(defn other [x] (let [one identity] (-> x one)))
(defn data [x] '(-> x one))
(defn local [-> x] (-> x one))
(defn wrong [x] (-> x many))
(require '[another :refer [->]])
(defn unknown [x] (-> x one))"
            );
            let parsed = crate::syntax::parse(path, lang, src.as_bytes());
            let lines: Vec<_> = parsed.component_calls.iter().map(|s| s.2).collect();
            assert_eq!(
                lines,
                if ns.contains("exclude") {
                    vec![4, 5]
                } else {
                    vec![]
                }
            );
        }
    }
}
