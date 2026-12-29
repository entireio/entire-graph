use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
use crate::syntax::receiver_code::Policy;

pub(super) const PYTHON: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Python,
        grammar: Grammar::Native(syntax::tree_sitter_python),
        stages: &PYTHON_STAGES,
        prepare: |i| i.native(),
    }),
    true,
)
.with_type_view(|_, src| syntax::Parser::new(unsafe { syntax::tree_sitter_python() }).parse(src))
.with_receivers(Policy::new(|n| {
    (n.ty() == b"call")
        .then(|| n.field(b"function"))?
        .filter(|f| f.ty() == b"attribute")
}))
.with_tree(project);

// Capture even an empty answer. A missing projection means the source
// view was not eligible for reuse and the reader must recover it.
fn project(file: &mut crate::model::File, tree: &syntax::Tree) {
    let Ok(source) = std::str::from_utf8(&file.content) else {
        return;
    };
    let (imports, classes) = syntax::python_scopes::project(tree, source, &file.symbols);
    file.project(crate::next::Projection::Python {
        imports: imports.into(),
        classes,
    });
}

const PYTHON_STAGES: Stages = Stages {
    adjust: Some(|v, node, entity| syntax::wrapper::extend(entity, node, v.src)),
    redact: true,
    walk: |v, _| syntax::secondary::walk::<syntax::secondary::Python>(v.root, v.src),
    ..Stages::DEFAULT
};
