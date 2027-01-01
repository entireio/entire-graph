use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
#[path = "haskell_actions.rs"]
mod haskell_actions;
#[path = "ocaml_alias.rs"]
mod ocaml_alias;

pub(super) const HASKELL: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Haskell,
        grammar: Grammar::Native(syntax::tree_sitter_haskell),
        stages: &Stages {
            nodes: &syntax::extra::functional::HASKELL,
            finish: Some(haskell_actions::collect),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const OCAML: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::OCaml,
        grammar: Grammar::Native(syntax::tree_sitter_ocaml),
        stages: &Stages {
            nodes: &syntax::extra::functional::OCAML,
            finish: Some(ocaml_alias::collect),
            ..Stages::DEFAULT
        },
        prepare: |i| {
            if i.path.ends_with(".mli") {
                let bytes = syntax::mask::ocaml_interface(i.src);
                i.masked(bytes)
            } else {
                i.native()
            }
        },
    }),
    true,
)
.with_tree(syntax::ocaml_modules::project);
