use super::{Backend, Extract, Grammar, Language, TreeReader};
use crate::syntax;

pub(super) const RATTLE: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Rust,
        grammar: Grammar::Native(syntax::tree_sitter_rattle),
        stages: &super::rust::RATTLE_VIEWS,
        prepare: |i| {
            let bytes = syntax::mask::rust(i.src);
            i.masked(bytes)
        },
    }),
    false,
)
.with_tree(syntax::rattle::project_tree);
