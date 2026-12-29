use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
#[path = "apply.rs"]
mod apply;

pub(super) const COMMON_LISP: Backend = Backend::new(Extract::File(super::script), false);
pub(super) const CLOJURE: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Clojure,
        grammar: Grammar::Native(syntax::tree_sitter_clojure),
        stages: &Stages {
            nodes: &syntax::extra::lisp::CLOJURE,
            finish: Some(apply::collect),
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
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
