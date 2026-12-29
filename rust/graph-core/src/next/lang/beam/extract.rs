use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const ELIXIR: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Elixir,
        grammar: Grammar::Native(syntax::tree_sitter_elixir),
        stages: &Stages {
            nodes: &syntax::extra::beam::ELIXIR,
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const ERLANG: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Erlang,
        grammar: Grammar::Native(syntax::tree_sitter_erlang),
        stages: &Stages {
            nodes: &syntax::extra::beam::ERLANG,
            calls: Some(|root, src, parsed| {
                parsed.call_exclusions = syntax::call_sites::erlang::collect(root, src);
            }),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
