use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::{model::File, syntax};

pub(super) const GO: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Go,
        grammar: Grammar::Native(syntax::tree_sitter_go),
        stages: &GO_STAGES,
        prepare: |i| i.native(),
    }),
    true,
)
.with_type_view(|_, src| syntax::Parser::new(unsafe { syntax::tree_sitter_go() }).parse(src))
.with_tree(project);

// A method passed by value is not a call. Keep the unresolved receiver,
// selector and source positions until package and import tables are ready.
fn project(file: &mut File, tree: &syntax::Tree, _: bool) {
    let Ok(src) = std::str::from_utf8(&file.content) else {
        return;
    };
    let Some(sites) = syntax::go_values::from_tree(src, tree) else {
        return;
    };
    // The dispatch reader appends a newline when missing. That is a
    // distinct view whose node offsets must be taken from its own parse.
    let dispatch = src.ends_with('\n').then(|| {
        let mut dispatch = Box::<syntax::go_dispatch::Dispatch>::default();
        dispatch.read_tree(file, src, tree, &[], true);
        dispatch
    });
    let facts = file.facts.get_or_insert_with(Default::default);
    facts.values = sites.into();
    if dispatch.is_some() {
        file.project(crate::next::Projection::Go(std::sync::Mutex::new(dispatch)));
    }
}

const GO_STAGES: Stages = Stages {
    check_clean: true,
    diagnose: Some(|src, out, detail| {
        let lost = syntax::go_gap::check(src, out)?;
        detail.push_str(&syntax::go_gap::detail(&lost));
        lost.is_empty().then_some("W_GO_GRAMMAR_GAP")
    }),
    walk: |v, _| syntax::visit::<syntax::go_nodes::Go>(v.root, v.src, false),
    ..Stages::DEFAULT
};
