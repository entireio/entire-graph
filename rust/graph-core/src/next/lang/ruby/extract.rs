use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
use crate::syntax::receiver_code::Policy;

pub(super) const RUBY: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Ruby,
        grammar: Grammar::Native(syntax::tree_sitter_ruby),
        stages: &Stages {
            walk: |v, _| syntax::secondary::walk::<syntax::secondary::Ruby>(v.root, v.src),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
)
.with_tree(syntax::ruby_scopes::project)
.with_receivers(Policy {
    name: Some(b"method"),
    ..Policy::new(|n| (n.ty() == b"call" && n.field(b"receiver").is_some()).then_some(n))
});
pub(super) const LIQUID: Backend = Backend::new(Extract::File(super::document), false);
