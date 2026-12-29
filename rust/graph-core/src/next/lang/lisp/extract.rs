use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
#[path = "apply.rs"]
mod apply;
#[path = "deref.rs"]
mod deref;

pub(super) const COMMON_LISP: Backend = Backend::new(Extract::File(super::script), false);
pub(super) const CLOJURE: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Clojure,
        grammar: Grammar::Native(syntax::tree_sitter_clojure),
        stages: &Stages {
            nodes: &syntax::extra::lisp::CLOJURE,
            finish: Some(deref::clojure),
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
            finish: Some(deref::script),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
