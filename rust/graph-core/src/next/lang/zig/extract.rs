use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
#[path = "callbacks.rs"]
mod callbacks;

pub(super) const ZIG: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Zig,
        grammar: Grammar::Native(syntax::tree_sitter_zig),
        stages: &Stages {
            finish: Some(callbacks::collect),
            nodes: &syntax::extra::zig::ZIG,
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
)
.with_tree(syntax::zig_paths::project);
