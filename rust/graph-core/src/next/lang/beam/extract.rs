use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
#[path = "elixir_local.rs"]
mod elixir_local;

pub(super) const ELIXIR: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Elixir,
        grammar: Grammar::Native(syntax::tree_sitter_elixir),
        stages: &Stages {
            nodes: &syntax::extra::beam::ELIXIR,
            finish: Some(elixir_local::collect),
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
            finish: Some(syntax::call_sites::erlang::named_invocations),
            calls: Some(|root, src, parsed| {
                parsed.call_exclusions = syntax::call_sites::erlang::collect(root, src);
            }),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
