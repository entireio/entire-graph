use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const JAVASCRIPT: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::JavaScript,
        grammar: Grammar::Dialect(|path, flow, _| unsafe {
            if flow || path.to_ascii_lowercase().ends_with(".jsx") {
                syntax::tree_sitter_tsx()
            } else {
                syntax::tree_sitter_javascript()
            }
        }),
        stages: &Stages {
            nodes: &syntax::extra::javascript::JAVASCRIPT,
            ..JAVASCRIPT_STAGES
        },
        prepare: |i| {
            if syntax::flow::detected(i.src) {
                let bytes = syntax::flow::mask(i.src);
                i.prepared(bytes, None, true, false)
            } else {
                i.native()
            }
        },
    }),
    true,
)
.with_tree(project)
.with_finish(finish);
pub(super) const TYPESCRIPT: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::TypeScript,
        grammar: Grammar::Dialect(|_, _, tsx| unsafe {
            if tsx {
                syntax::tree_sitter_tsx()
            } else {
                syntax::tree_sitter_typescript()
            }
        }),
        stages: &Stages {
            nodes: &syntax::extra::javascript::TYPESCRIPT,
            ..TYPESCRIPT_STAGES
        },
        prepare: |i| {
            let tsx = i.path.to_ascii_lowercase().ends_with(".tsx");
            let bytes = syntax::mask::typescript(i.src, tsx);
            i.prepared(bytes, None, false, tsx)
        },
    }),
    true,
)
.with_type_view(|path, src| {
    let tsx = path.to_ascii_lowercase().ends_with(".tsx");
    let grammar = unsafe {
        if tsx {
            syntax::tree_sitter_tsx()
        } else {
            syntax::tree_sitter_typescript()
        }
    };
    let mut parser = syntax::Parser::new(grammar);
    let mut text = std::borrow::Cow::Owned(syntax::mask::typescript(src, tsx));
    syntax::dialect::parse(&mut parser, (Language::TypeScript, path), src, &mut text)
})
.with_tree(project)
.with_finish(finish);
pub(super) const VUE: Backend = Backend::new(
    Extract::File(|f| {
        let stem = super::stem(&f.path);
        let component = crate::fallback::simple(
            "component",
            stem,
            &format!("Vue component {stem}"),
            1,
            f.content.split(|&b| b == b'\n').count(),
            stem,
        );
        crate::fallback::vue::component(&f.path, &f.content, component)
    }),
    true,
)
.with_finish(finish);
pub(super) const ASTRO: Backend =
    Backend::new(Extract::Component(crate::fallback::components::parse), true).with_finish(finish);
pub(super) const SVELTE: Backend =
    Backend::new(Extract::Component(crate::fallback::components::parse), true).with_finish(finish);
pub(super) const EJS: Backend = Backend::new(Extract::Text(crate::fallback::ejs::parse), false);

const JAVASCRIPT_STAGES: Stages = Stages {
    retry: Some(|root, _, masked, _| root.has_error() && syntax::mask::jsx(root, masked.to_mut())),
    redact: true,
    parameters: |row, src| Some(syntax::js_parameters::names(row, src)),
    finish: Some(|v, parsed| {
        let src = v.src;
        let declared = parsed.entities.len();
        syntax::recovery::supplement(v.path, src, &mut parsed.entities);
        if parsed.entities.len() > declared {
            syntax::secrets::redact_supplemented(v.root, src, &mut parsed.entities[declared..]);
        }
        if v.inline
            || src.windows(6).any(|s| s == b"export")
                && (src.windows(7).any(|s| s == b"default")
                    || src.windows(11).any(|s| s == b"defineStore")
                    || src.windows(3).any(|s| s == b"vue")
                    || src.windows(5).any(|s| s == b"pinia"))
        {
            syntax::vue::declarations(v.root, src, v.inline, &mut parsed.entities);
        }
    }),
    walk: |v, _| syntax::visit::<syntax::javascript_nodes::Script<false>>(v.root, v.src, v.inline),
    ..Stages::DEFAULT
};

const TYPESCRIPT_STAGES: Stages = Stages {
    walk: |v, _| syntax::visit::<syntax::javascript_nodes::Script<true>>(v.root, v.src, v.inline),
    // A declaration mask can hide a loader followed by property access.
    original_imports: true,
    ..JAVASCRIPT_STAGES
};

use crate::{fallback, model::File};

fn finish(file: &mut File, syntax_only: bool) {
    if file.language == "Vue" {
        apply_vue_view(file, syntax_only);
    }
    if !syntax_only {
        syntax::js_scopes::check_truncation(file);
    }
}

fn apply_vue_view(f: &mut File, syntax_only: bool) {
    let view = fallback::vue::view(&f.content);
    f.content = view.script;
    f.script_sources = view.sources;
    if !syntax_only && !view.blocks.is_empty() {
        f.vue_blocks = view.blocks;
        f.vue_setup = view.setup;
        f.vue_template = view.markup;
    }
}

fn project(file: &mut File, tree: &syntax::Tree, _: bool) {
    syntax::http_routes::project(file, tree);
    syntax::js_scopes::project(file, tree);
}
