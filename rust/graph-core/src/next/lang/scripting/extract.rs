use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;
#[path = "lua_local.rs"]
mod lua_local;
#[path = "perl_local.rs"]
mod perl_local;

pub(super) const LUA: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Lua,
        grammar: Grammar::Native(syntax::tree_sitter_lua),
        stages: &Stages {
            nodes: &syntax::extra::scripting::LUA,
            finish: Some(lua_local::collect),
            ..LUA_STAGES
        },
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const PERL: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Perl,
        grammar: Grammar::Native(syntax::tree_sitter_perl),
        stages: &Stages {
            finish: Some(perl_local::collect),
            walk: |v, _| syntax::secondary::walk::<syntax::secondary::Perl>(v.root, v.src),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const GDSCRIPT: Backend = Backend::new(Extract::File(super::script), false);
pub(super) const DREAMMAKER: Backend = Backend::new(Extract::File(super::script), false);

const LUA_STAGES: Stages = Stages {
    // In Luau an identifier node can begin inside the preceding annotation.
    modules: Some(|root, masked, out| syntax::extra::lua::modules(root, masked, Some(out))),
    ..Stages::DEFAULT
};
