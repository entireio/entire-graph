use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
#[path = "apply.rs"]
mod apply;
#[path = "deref.rs"]
mod deref;
#[path = "refers.rs"]
mod refers;
#[path = "require.rs"]
mod require;
#[path = "threading.rs"]
mod threading;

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

fn clojure(view: &View, parsed: &mut Parsed) {
    apply::collect(view, parsed);
    if crate::next::use_family("Clojure") {
        require::collect(view, parsed);
        threading::collect(view, parsed, b"clojure.core");
        deref::collect(view, parsed, b"clojure.core");
    }
}

fn script(view: &View, parsed: &mut Parsed) {
    if crate::next::use_family("ClojureScript") {
        require::collect(view, parsed);
        threading::collect(view, parsed, b"cljs.core");
        deref::collect(view, parsed, b"cljs.core");
    }
}

pub(super) const COMMON_LISP: Backend = Backend::new(Extract::File(super::script), false);
pub(super) const CLOJURE: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Clojure,
        grammar: Grammar::Native(syntax::tree_sitter_clojure),
        stages: &Stages {
            nodes: &syntax::extra::lisp::CLOJURE,
            finish: Some(clojure),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const CLOJURESCRIPT: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Clojure,
        grammar: Grammar::Native(syntax::tree_sitter_clojure),
        stages: &Stages {
            nodes: &syntax::extra::lisp::CLOJURE,
            finish: Some(script),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
