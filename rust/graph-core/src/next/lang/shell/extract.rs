use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const BASH: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Bash,
        grammar: Grammar::Native(syntax::tree_sitter_bash),
        stages: &Stages {
            walk: |v, _| syntax::secondary::walk::<syntax::secondary::Bash>(v.root, v.src),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const ZSH: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Zsh,
        grammar: Grammar::Native(syntax::tree_sitter_zsh),
        stages: &Stages::DEFAULT,
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const POWERSHELL: Backend =
    Backend::new(Extract::Text(syntax::powershell::parse), false);
