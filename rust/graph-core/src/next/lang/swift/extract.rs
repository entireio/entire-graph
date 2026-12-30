use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
use crate::syntax::receiver_code::Policy;

pub(super) const SWIFT: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Swift,
        grammar: Grammar::Native(syntax::tree_sitter_swift),
        stages: &Stages {
            nodes: &syntax::extra::swift::SWIFT,
            ..Stages::DEFAULT
        },
        prepare: |i| {
            let bytes = syntax::mask::swift(i.src);
            i.masked(bytes)
        },
    }),
    true,
)
.with_scope_mask(syntax::mask::swift)
.with_type_view(|_, src| {
    syntax::Parser::new(unsafe { syntax::tree_sitter_swift() }).parse(&syntax::mask::swift(src))
})
.with_receivers(Policy {
    mask: Some(|_, src| syntax::mask::swift(src)),
    generic_calls: true,
    ..Policy::new(syntax::receiver_code::navigation)
})
.with_tree(syntax::swift_receivers::project);
