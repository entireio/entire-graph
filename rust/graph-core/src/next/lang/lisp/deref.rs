//! The Clojure reader expands @x into (clojure.core/deref x), with
//! cljs.core as the corresponding namespace when compiling ClojureScript.
//! A parameter named deref or an unrelated namespace's defn is not that Var.
use super::{super::local_targets::Targets, forms};
use crate::{
    model::Parsed,
    syntax::{call_sites::lisp_reader::Facts, View},
};

pub(super) fn collect(view: &View, parsed: &mut Parsed, core: &[u8]) {
    let src = view.src;
    if view.root.has_error()
        || (core != b"cljs.core"
            && !src.contains(&b'@')
            && !parsed.entities.iter().any(|e| e.name == "deref"))
    {
        return;
    }
    let mut ns = None;
    let mut defs = Vec::new();
    let mut namespace = None;
    for form in forms(view.root).filter(|n| n.ty() == b"list_lit") {
        let mut list = forms(form);
        let Some(head) = list.next() else { continue };
        match head.text(src) {
            b"ns" if namespace.is_none() => {
                let Some(name) = list.next().filter(|n| n.ty() == b"sym_lit") else {
                    return;
                };
                ns = Some(form);
                namespace = Some(name.field(b"name").unwrap_or(name).text(src) == core);
            }
            // A JVM namespace can be split across files introduced by
            // (in-ns 'example). A computed namespace is not evidence.
            b"in-ns" | b"clojure.core/in-ns" if namespace.is_none() && core == b"clojure.core" => {
                let Some(quoted) = list.next().filter(|n| n.ty() == b"quoting_lit") else {
                    return;
                };
                let Some(id) = forms(quoted).next().filter(|n| n.ty() == b"sym_lit") else {
                    return;
                };
                if list.next().is_some() || id.text(src) == core {
                    return;
                }
                namespace = Some(false);
            }
            b"ns" | b"in-ns" | b"clojure.core/in-ns" => return,
            b"defn" | b"defn-" if namespace.is_some() => defs.push(form),
            _ => {}
        }
    }
    let mut targets = Targets::new(&parsed.entities, &defs);
    let Some(is_core) = namespace else { return };
    let mut facts = Facts::default();
    if core == b"cljs.core" {
        facts.module =
            ns.and_then(|n| super::refers::collect(n, &defs, src, &targets, &mut facts.native));
    }
    if is_core {
        let Some(at) = targets.get(b"deref") else {
            facts.store(&mut parsed.call_exclusions);
            return;
        };
        if defs.iter().any(|&def| {
            def.start() == at && forms(def).next().is_some_and(|n| n.text(src) == b"defn")
        }) {
            facts.target = Some(at);
        }
    }
    for owner in defs {
        if !owner.text(src).contains(&b'@') {
            continue;
        }
        let mut todo: Vec<_> = forms(owner).skip(2).collect();
        while let Some(n) = todo.pop() {
            match n.ty() {
                b"derefing_lit" => {
                    if is_core {
                        if let Some(target) = targets.get(b"deref").filter(|&at| owner.start() > at)
                        {
                            targets.record(&mut parsed.component_calls, owner, target, n);
                        }
                    } else {
                        facts.callers.push(owner.start());
                    }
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
    facts.store(&mut parsed.call_exclusions);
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

#[test]
fn clojure_reader_retains_only_core_definitions_and_unquoted_clients() {
    for (path, lang, core) in [
        ("core.clj", "Clojure", "clojure.core"),
        ("core.cljs", "ClojureScript", "cljs.core"),
    ] {
        let src = format!("(ns {core})\n(defn deref [v] v)");
        let parsed = crate::syntax::parse(path, lang, src.as_bytes());
        let facts = Facts::get(&parsed.call_exclusions).expect("core definition");
        assert_eq!(facts.target, Some(src.find("(defn").unwrap()));
        let parsed = crate::syntax::parse(
            path,
            lang,
            b"(ns demo)
(defn deref [v] v)
(defn data [x] '(foo @x))
(defn real [deref x] [@x @x])",
        );
        let facts = Facts::get(&parsed.call_exclusions).expect("reader client");
        assert_eq!(facts.target, None);
        assert_eq!(
            facts.callers,
            [parsed
                .entities
                .iter()
                .find(|e| e.name == "real")
                .unwrap()
                .source_start_byte]
        );
        assert!(!parsed.call_exclusions.native().is_empty());
    }
}

#[test]
fn clojure_reader_accepts_literal_split_namespace_only() {
    for (ns, want) in [
        ("'demo.part", true),
        ("computed", false),
        ("'clojure.core", false),
    ] {
        let src = format!("(in-ns {ns})\n(defn use-cell [x] @x)");
        let parsed = crate::syntax::parse("part.clj", "Clojure", src.as_bytes());
        assert_eq!(Facts::get(&parsed.call_exclusions).is_some(), want);
    }
}
