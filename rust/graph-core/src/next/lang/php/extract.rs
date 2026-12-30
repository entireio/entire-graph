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
    project_mask: true,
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

#[test]
fn declaration_projection_preserves_php_mask_but_raw_keys_use_original_bytes() {
    let mut file = crate::model::File {
        path: "src/State.php".into(),
        language: "PHP".into(),
        content: b"<?php enum State { case Ready; public const int Limit = 1; public function run() { $this->work(); } }".to_vec(),
        ..Default::default()
    };
    assert_ne!(syntax::mask::php(&file.content), file.content);
    let mut tree = None;
    PHP.raw(&mut file, &mut tree);
    assert!(tree.is_none());
    let independent = syntax::receiver_code::read(&file);
    assert!(independent.is_some());
    PHP.declarations(&mut file, true, false, Some(&mut tree));
    let Some(tree) = tree else {
        panic!("missing PHP declaration tree")
    };
    PHP.project(&mut file, &tree, false);
    assert!(file.facts.as_ref().is_some_and(|f| f.receivers.is_some()));
    assert_eq!(syntax::receiver_code::read(&file), independent);
}
