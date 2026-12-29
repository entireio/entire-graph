//! In a plain Clojure namespace an application of clojure.core/apply to
//! a named defn and a literal argument vector invokes that function.
//! Stay out of macro arguments, destructuring, aliases and nested scopes.
use super::super::local_targets::Targets;
use crate::{
    model::Parsed,
    syntax::{Node, View},
};
use std::collections::HashMap;

fn values(form: Node) -> Vec<Node> {
    form.children()
        .into_iter()
        .filter(|n| !matches!(n.ty(), b"comment" | b"dis_expr"))
        .collect()
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if view.root.has_error() || !src.windows(5).any(|s| s == b"apply") {
        return;
    }
    let mut definitions = Vec::new();
    let mut arities = HashMap::new();
    let mut plain = true;
    let mut namespace = false;
    for form in values(view.root) {
        if form.ty() != b"list_lit" {
            continue;
        }
        let parts = values(form);
        let Some(head) = parts.first() else {
            continue;
        };
        match head.text(src) {
            b"ns" if !namespace && definitions.is_empty() => {
                namespace = true;
                plain &= parts.len() == 2;
            }
            b"ns" | b"in-ns" => return,
            b"defn" | b"defn-" => {
                let [_, name, params, ..] = parts.as_slice() else {
                    return;
                };
                plain &= name.text(src) != b"apply";
                if params.ty() != b"vec_lit" {
                    continue;
                }
                let args = values(*params);
                if !args
                    .iter()
                    .all(|n| n.ty() == b"sym_lit" && n.text(src) != b"&")
                {
                    continue;
                }
                definitions.push(form);
                arities.insert(form.start(), args.len());
            }
            b"def" | b"defmacro" | b"refer" | b"require" | b"use" | b"intern"
            | b"alter-var-root" | b"ns-unmap" => return,
            _ => {}
        }
    }
    let mut targets = Targets::new(&parsed.entities, &definitions);
    for def in definitions {
        let parts = values(def);
        let params = values(parts[2]);
        for statement in parts[3..].iter().filter(|n| n.ty() == b"list_lit") {
            let parts = values(*statement);
            let [op, target, args] = parts.as_slice() else {
                continue;
            };
            if !(op.text(src) == b"clojure.core/apply" || plain && op.text(src) == b"apply")
                || target.ty() != b"sym_lit"
                || args.ty() != b"vec_lit"
                || params
                    .iter()
                    .any(|p| p.text(src) == op.text(src) || p.text(src) == target.text(src))
            {
                continue;
            }
            if let Some(at) = targets
                .get(target.text(src))
                .filter(|&at| at < def.start() && arities.get(&at) == Some(&values(*args).len()))
            {
                targets.record(&mut parsed.component_calls, def, at, *target);
            }
        }
    }
}

#[test]
fn clojure_apply_requires_unshadowed_defn_and_matching_vector() {
    let parsed = crate::syntax::parse(
        "cart.clj",
        "Clojure",
        b"(ns cart)
(defn cost [x] x)
(defn total [] (apply cost [1]))
(defn caller [cost] (apply cost [2]))
(defn local [apply] (apply cost [3]))
(defn wrong [] (apply cost []))
(defn literal [] '(apply cost [1]))",
    );
    let lines: Vec<_> = parsed.component_calls.iter().map(|s| s.2).collect();
    assert_eq!(lines, [3]);
}
