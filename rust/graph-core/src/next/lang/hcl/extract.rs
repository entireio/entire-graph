use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const HCL: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Hcl,
        grammar: Grammar::Native(syntax::tree_sitter_hcl),
        stages: &Stages {
            nodes: &syntax::extra::hcl::HCL,
            ..HCL_STAGES
        },
        prepare: |i| i.native(),
    }),
    false,
)
.with_relation_tree(syntax::hcl::project);

const HCL_STAGES: Stages = Stages {
    walk: |v, _| syntax::hcl::walk(v.root, v.src),
    ..Stages::DEFAULT
};
