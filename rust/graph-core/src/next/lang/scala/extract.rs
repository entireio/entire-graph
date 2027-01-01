use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
use crate::syntax::receiver_code::Policy;

pub(super) const SCALA: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Scala,
        grammar: Grammar::Native(syntax::tree_sitter_scala),
        stages: &SCALA_STAGES,
        prepare: |i| i.native(),
    }),
    true,
)
.with_type_view(|_, src| syntax::Parser::new(unsafe { syntax::tree_sitter_scala() }).parse(src))
.with_receivers(Policy::new(syntax::receiver_code::field));

const SCALA_STAGES: Stages = Stages {
    calls: Some(|root, src, parsed| {
        let (sites, declarations) = syntax::call_sites::scala::collect(root, src);
        parsed.call_exclusions = sites;
        parsed.scala = Some(declarations);
    }),
    ..Stages::DEFAULT
};
