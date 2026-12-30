use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const RUST: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Rust,
        grammar: Grammar::Native(syntax::tree_sitter_rust),
        stages: &RUST_VIEWS,
        prepare: |i| {
            let (bytes, tree) = syntax::mask::rust_with_tree(i.src);
            i.prepared(bytes, tree, false, false)
        },
    }),
    true,
)
.with_type_view(|_, src| {
    let (bytes, tree) = syntax::mask::rust_with_tree(src);
    tree.or_else(|| syntax::Parser::new(unsafe { syntax::tree_sitter_rust() }).parse(&bytes))
})
.with_tree(|file, tree, _| {
    syntax::lexical::project(file, tree);
    syntax::rust_receivers::project(file, tree);
});

// Plain Rust can use Rattle keywords as names. A successful Rust retry
// recovers declarations but should never emit a second dialect view.
pub(super) const RUST_VIEWS: Stages = Stages {
    dialect: Some(syntax::DialectPass {
        dialect: syntax::dialect::Dialect::Rattle,
        recover: syntax::rattle::plain_rust,
        declarations: syntax::rattle::declarations,
    }),
    walk: |v, _| syntax::secondary::walk::<syntax::secondary::Rust>(v.root, v.src),
    ..Stages::DEFAULT
};
