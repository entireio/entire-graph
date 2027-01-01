//! REQUIRE usually denotes dependency loading, which the call scanner
//! excludes. A namespace can instead declare and define its own function.
//! Only recognize a declared Var and plain calls inside known code forms.
use super::{super::local_targets::Targets, forms};
use crate::{
    model::Parsed,
    syntax::{Node, View},
};

fn invocation(
    owner: Node,
    src: &[u8],
    name: &[u8],
    targets: &Targets<'_>,
    arities: &[usize],
) -> Option<Node> {
    let mut todo: Vec<_> = forms(owner).skip(2).collect();
    let mut site = None;
    while let Some(n) = todo.pop() {
        if n.ty() == b"sym_lit" && n.field(b"name").unwrap_or(n).text(src) == name {
            // Any binding or non-call reference could hide the Var.
            return None;
        }
        if n.ty() == b"list_lit" {
            let mut terms = forms(n);
            let Some(head) = terms.next() else { continue };
            let op = head.text(src);
            if op == name {
                if arities.contains(&terms.count()) {
                    site = Some(head);
                }
                continue;
            }
            // Branches of a multi-arity defn begin with a parameter vector.
            if head.ty() != b"vec_lit"
                && !matches!(
                    op,
                    b"fn" | b"fn*" | b"let" | b"binding" | b"do" | b"if" | b"when" | b"and" | b"or"
                )
                && targets.get(op).is_none()
            {
                continue;
            }
        } else if n.ty() != b"vec_lit" && n.ty() != b"map_lit" {
            continue;
        }
        todo.extend(forms(n));
    }
    site
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    if view.root.has_error()
        || !parsed
            .entities
            .iter()
            .any(|e| e.kind == "function" && matches!(e.name.as_str(), "require" | "use"))
    {
        return;
    }
    let src = view.src;
    let mut defs = Vec::new();
    let mut declared = std::collections::HashMap::new();
    let mut ns = false;
    for form in forms(view.root).filter(|n| n.ty() == b"list_lit") {
        let mut terms = forms(form);
        let Some(head) = terms.next() else { continue };
        match head.text(src) {
            b"ns" if !ns => ns = true,
            b"ns" | b"in-ns" | b"clojure.core/in-ns" | b"intern" | b"ns-unmap" => return,
            b"declare" if ns => {
                for id in terms
                    .filter(|n| n.ty() == b"sym_lit" && matches!(n.text(src), b"require" | b"use"))
                {
                    declared.insert(id.text(src), form.start());
                }
            }
            b"def" | b"defonce" | b"defmacro"
                if terms
                    .next()
                    .is_some_and(|n| matches!(n.text(src), b"require" | b"use")) =>
            {
                return
            }
            b"defn" | b"defn-" if ns => defs.push(form),
            _ => {}
        }
    }
    let mut targets = Targets::new(&parsed.entities, &defs);
    for &def in &defs {
        let Some(name) = forms(def).nth(1).map(|n| n.text(src)) else {
            continue;
        };
        let Some(&start) = declared.get(name) else {
            continue;
        };
        if start >= def.start() || targets.get(name) != Some(def.start()) {
            continue;
        }
        let arities: Vec<_> = super::threading::branches(def)
            .iter()
            .filter_map(|branch| {
                let params = branch.first()?;
                (params.ty() == b"vec_lit" && !forms(*params).any(|p| p.text(src) == b"&"))
                    .then(|| forms(*params).count())
            })
            .collect();
        for &owner in defs
            .iter()
            .filter(|d| d.start() > start && d.start() != def.start())
        {
            if let Some(site) = invocation(owner, src, name, &targets, &arities) {
                targets.record(&mut parsed.component_calls, owner, def.start(), site)
            }
        }
    }
}

#[test]
fn clojure_declared_loading_name_needs_a_real_defn_and_direct_call() {
    for (path, lang) in [("sample.clj", "Clojure"), ("sample.cljs", "ClojureScript")] {
        let parsed = crate::syntax::parse(
            path,
            lang,
            b"(ns sample)
(declare require use)
(defn foo [a] (require a))
(defn require ([x] x) ([x y] [x y]))
(defn bar [a] (let [b a] (require a b)))
(defn alias [require x] (require x))
(defn data [x] '(require x))
(defn value [x] (let [require identity] (require x)))
(defn mismatch [] (require))
(defn external [x] (use x))",
        );
        let lines: Vec<_> = parsed.component_calls.iter().map(|c| c.2).collect();
        assert_eq!(lines, [3, 5]);
    }
}
