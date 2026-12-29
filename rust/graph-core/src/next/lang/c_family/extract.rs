use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const C: Backend = Backend::new(
    Extract::Header {
        declarations: syntax::c_family::declarations,
        raw: syntax::c_family::parse_refined,
        fast: syntax::c_family::fast,
    },
    false,
);
pub(super) const CPP: Backend = Backend::new(
    Extract::Header {
        declarations: syntax::c_family::declarations,
        raw: syntax::c_family::parse_refined,
        fast: syntax::c_family::fast,
    },
    false,
)
.with_type_view(|path, src| {
    let projected = syntax::dialect::kernels::project(path, src);
    let masked = syntax::c_family::masked(projected.as_deref().unwrap_or(src));
    syntax::Parser::new(unsafe { syntax::c_family::tree_sitter_cpp() }).parse(&masked)
});
pub(super) const OBJECTIVE_C: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::ObjectiveC,
        grammar: Grammar::Native(syntax::tree_sitter_objc),
        stages: &OBJECTIVE_C_STAGES,
        prepare: |i| {
            let bytes = syntax::mask::objc(i.src);
            i.masked(bytes)
        },
    }),
    true,
)
.with_scope_mask(syntax::mask::objc)
.with_tree(|file, tree, _| syntax::objc::project(file, tree));
pub(super) const OBJECTIVE_CPP: Backend =
    Backend::new(Extract::File(syntax::c_family::objcpp::parse), true);

const OBJECTIVE_C_STAGES: Stages = Stages {
    retry: Some(|root, pass, masked, suffixes| {
        // An annotation may look like a clean declarator to the grammar.
        if pass == 0 && syntax::objc::declarations::project(root, masked.to_mut(), suffixes) {
            return true;
        }
        if !root.has_error() {
            return false;
        }
        let grammar = unsafe { syntax::tree_sitter_objc() };
        let types = syntax::c_family::macros::type_arguments(root, masked, grammar, None);
        if types.is_empty() {
            return false;
        }
        syntax::c_family::macros::apply(masked.to_mut(), &types);
        true
    }),
    walk: |v, parsed| {
        let mut out = syntax::secondary::walk::<syntax::secondary::ObjectiveC>(v.root, v.src);
        if !syntax::objc::declarations::members(&mut out, v.masked) && !v.root.has_error() {
            parsed.failures.push(syntax::diagnostic(
                v.path,
                "E_PARSE_ERROR",
                "unreadable Objective-C member declaration".into(),
            ));
        }
        out
    },
    adjust: Some(|v, node, entity| {
        syntax::objc::declarations::signature(node, entity, v.src, v.masked, v.suffixes)
    }),
    finish: Some(|v, parsed| syntax::recovery::objc_methods(v.src, &mut parsed.entities)),
    ..Stages::DEFAULT
};

// Header probing can establish the dialect from an Objective-C expression.
// Finish extraction on that exact view, including the normal retry policy.
pub(in crate::syntax) fn objective_header(
    file: &mut crate::model::File,
    probe: Option<(Vec<u8>, syntax::Tree)>,
    raw: Option<&mut Option<syntax::Tree>>,
    project: bool,
) -> crate::model::Parsed {
    let (masked, tree) = match probe {
        Some((bytes, tree)) => (bytes, Some(tree)),
        None => (syntax::mask::objc(&file.content), None),
    };
    let mut kept = None;
    let parsed = syntax::parse_masked(
        &file.path,
        &file.content,
        (masked.into(), tree),
        (
            Language::ObjectiveC,
            unsafe { syntax::tree_sitter_objc() },
            &OBJECTIVE_C_STAGES,
        ),
        0,
        syntax::ParseMode::Source,
        (project || raw.is_some()).then_some(&mut kept),
    );
    if let Some(out) = raw {
        *out = kept;
    } else if let Some(tree) = kept.filter(|_| parsed.failures.is_empty()) {
        syntax::objc::project(file, &tree);
    }
    parsed
}
