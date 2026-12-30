use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
use crate::syntax::receiver_code::Policy;

pub(super) const PHP: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Php,
        grammar: Grammar::Native(syntax::tree_sitter_php),
        stages: &Stages {
            nodes: &syntax::extra::php::PHP,
            ..PHP_STAGES
        },
        prepare: |i| {
            let bytes = syntax::mask::php(i.src);
            i.masked(bytes)
        },
    }),
    true,
)
.with_scope_mask(syntax::mask::php)
.with_tree(syntax::php_scopes::project)
.with_receivers(Policy {
    name: Some(b"name"),
    mask: Some(|_, src| syntax::mask::php(src)),
    php_strings: true,
    ..Policy::new(|n| {
        matches!(
            n.ty(),
            b"member_call_expression"
                | b"nullsafe_member_call_expression"
                | b"scoped_call_expression"
        )
        .then_some(n)
    })
});
pub(super) const BLADE: Backend = Backend::new(Extract::File(super::document), false);

const PHP_STAGES: Stages = Stages {
    redact: true,
    finish: Some(|v, parsed| {
        parsed.namespace_sites = Some(Box::new(syntax::namespaces::php(
            v.root,
            v.src,
            Some(&mut parsed.entities),
        )));
    }),
    source_order: |entities| entities.iter().any(|entity| entity.kind == "namespace"),
    ..Stages::DEFAULT
};
