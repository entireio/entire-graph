use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
use crate::syntax::receiver_code::Policy;

pub(super) const JAVA: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Java,
        grammar: Grammar::Native(syntax::tree_sitter_java),
        stages: &Stages {
            nodes: &syntax::extra::jvm::JAVA,
            ..Stages::DEFAULT
        },
        prepare: |i| {
            let bytes = syntax::mask::java(i.src);
            i.masked(bytes)
        },
    }),
    true,
)
.with_type_view(|_, src| {
    syntax::Parser::new(unsafe { syntax::tree_sitter_java() }).parse(&syntax::mask::java(src))
})
.with_tree(|file, tree, _| syntax::java_scopes::project(file, tree));
pub(super) const KOTLIN: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Kotlin,
        grammar: Grammar::Native(syntax::tree_sitter_kotlin),
        stages: &Stages {
            nodes: &syntax::extra::jvm::KOTLIN,
            ..KOTLIN_STAGES
        },
        prepare: |i| {
            let (path, src) = (i.path, i.src);
            let bytes = syntax::mask::kotlin(src, path.ends_with(".kts"));
            let mut parsed = i.masked(bytes);
            if crate::gradle::build(path) {
                crate::gradle::tasks(path, src, &mut parsed.entities);
            }
            parsed
        },
    }),
    true,
)
.with_type_view(|path, src| {
    let mut parser = syntax::Parser::new(unsafe { syntax::tree_sitter_kotlin() });
    let mut masked = syntax::mask::kotlin(src, path.ends_with(".kts"));
    let mut tree = parser.parse(&masked)?;
    for _ in 0..4 {
        if !syntax::mask::kotlin_lost(unsafe { syntax::ts_tree_root_node(tree.0) }, &mut masked) {
            break;
        }
        tree = parser.parse(&masked)?;
    }
    Some(tree)
})
.with_tree(|file, tree, _| syntax::kotlin_members::project(file, tree))
.with_receivers(Policy {
    mask: Some(|path, src| syntax::mask::kotlin(src, path.ends_with(".kts"))),
    ..Policy::new(syntax::receiver_code::navigation)
});
pub(super) const GROOVY: Backend = Backend::new(
    Extract::Text(|path, src| {
        let mut parsed = syntax::groovy::parse(path, src);
        if crate::gradle::build(path) {
            crate::gradle::tasks(path, src, &mut parsed.entities);
        }
        parsed
    }),
    true,
);

const KOTLIN_STAGES: Stages = Stages {
    retry: Some(|root, _, masked, _| syntax::mask::kotlin_lost(root, masked.to_mut())),
    redact: true,
    tolerate: Some(syntax::reparse::kotlin_member_separators),
    ..Stages::DEFAULT
};
