use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
use crate::syntax::receiver_code::Policy;
#[path = "julia_local.rs"]
mod julia_local;
#[path = "r_local.rs"]
mod r_local;

pub(super) const MATLAB: Backend = Backend::new(Extract::Text(crate::matlab::parse), false);
pub(super) const JULIA: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Julia,
        grammar: Grammar::Native(syntax::tree_sitter_julia),
        stages: &Stages {
            nodes: &syntax::extra::scientific::JULIA,
            finish: Some(julia_local::collect),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
)
.with_receivers(Policy::new(syntax::receiver_code::field));
pub(super) const R: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::R,
        grammar: Grammar::Native(syntax::tree_sitter_r),
        stages: &Stages {
            nodes: &syntax::extra::scientific::R,
            finish: Some(r_local::collect),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
