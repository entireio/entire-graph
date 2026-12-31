use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const DART: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Dart,
        grammar: Grammar::Native(syntax::tree_sitter_dart),
        stages: &Stages {
            nodes: &syntax::extra::dart::DART,
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
