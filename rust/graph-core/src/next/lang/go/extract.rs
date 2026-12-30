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
    file.facts.get_or_insert_with(Default::default).values = sites.into();
    // A package worker installed the exact route masks before this hook.
    if src.ends_with('\n') && syntax::go_dispatch::Projection::get(file).is_none() {
        syntax::go_dispatch::Projection::prepare(file, tree, &[], true);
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
