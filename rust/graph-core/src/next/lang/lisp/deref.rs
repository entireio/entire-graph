//! The Clojure reader expands @x into (clojure.core/deref x), with
//! cljs.core as the corresponding namespace when compiling ClojureScript.
//! A parameter named deref or an unrelated namespace's defn is not that Var.
use super::super::local_targets::Targets;
use crate::{
    model::Parsed,
    syntax::{Node, View},
};

fn forms(n: Node) -> impl Iterator<Item = Node> {
    n.children().into_iter().filter(|child| {
        !matches!(
            child.ty(),
            b"comment" | b"dis_expr" | b"meta_lit" | b"old_meta_lit"
        )
    })
}

pub(super) fn clojure(view: &View, parsed: &mut Parsed) {
    super::apply::collect(view, parsed);
    collect(view, parsed, b"clojure.core");
}

pub(super) fn script(view: &View, parsed: &mut Parsed) {
    collect(view, parsed, b"cljs.core");
}

fn collect(view: &View, parsed: &mut Parsed, core: &[u8]) {
    let src = view.src;
    if view.root.has_error()
        || !src.contains(&b'@')
        || !parsed.entities.iter().any(|e| e.name == "deref")
    {
        return;
    }
    let mut defs = Vec::new();
    let mut namespace = false;
    for form in forms(view.root).filter(|n| n.ty() == b"list_lit") {
        let mut list = forms(form);
        let Some(head) = list.next() else { continue };
        match head.text(src) {
            b"ns"
                if !namespace
                    && list
                        .next()
                        .is_some_and(|n| n.field(b"name").unwrap_or(n).text(src) == core) =>
            {
                namespace = true
            }
            b"ns" | b"in-ns" | b"clojure.core/in-ns" => return,
            b"defn" | b"defn-" if namespace => defs.push(form),
            _ => {}
        }
    }
    let mut targets = Targets::new(&parsed.entities, &defs);
    let Some(target) = targets.get(b"deref") else {
        return;
    };
    for owner in defs {
        if owner.start() <= target || !owner.text(src).contains(&b'@') {
            continue;
        }
        let mut todo: Vec<_> = forms(owner).skip(2).collect();
        while let Some(n) = todo.pop() {
            match n.ty() {
                b"derefing_lit" => {
                    targets.record(&mut parsed.component_calls, owner, target, n);
                    break;
                }
                b"syn_quoting_lit"
                | b"quoting_lit"
                | b"var_quoting_lit"
                | b"read_cond_lit"
                | b"splicing_read_cond_lit"
                | b"tagged_or_ctor_lit" => continue,
                b"list_lit"
                    if forms(n).next().is_some_and(|h| {
                        matches!(
                            h.text(src),
                            b"quote"
                                | b"comment"
                                | b"clojure.core/comment"
                                | b"cljs.core/comment"
                                | b"defn"
                                | b"defn-"
                                | b"defmacro"
                        )
                    }) =>
                {
                    continue
                }
                _ => {}
            }
            todo.extend(forms(n));
        }
    }
}

#[test]
fn deref_reader_requires_core_and_executable_form() {
    for (path, lang, core) in [
        ("core.clj", "Clojure", "clojure.core"),
        ("core.cljs", "ClojureScript", "cljs.core"),
    ] {
        for name in [core, "example"] {
            let src = format!(
                "(ns {name})
(defn deref [x] x)
(defn use-it [deref x] (if x @x nil))
(defn data [x] ['@x (quote @x) (comment @x) #_@x \"@x\"])
(defn quoted [x] `@x)"
            );
            let parsed = crate::syntax::parse(path, lang, src.as_bytes());
            let lines: Vec<_> = parsed.component_calls.iter().map(|x| x.2).collect();
            assert_eq!(lines, if name == core { vec![3] } else { vec![] });
        }
    }
}
