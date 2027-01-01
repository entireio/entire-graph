use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const CSHARP: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::CSharp,
        grammar: Grammar::Native(syntax::tree_sitter_c_sharp),
        stages: &CSHARP_STAGES,
        prepare: |i| {
            let bytes = syntax::mask::csharp(i.src);
            i.masked(bytes)
        },
    }),
    true,
)
.with_type_view(|_, src| {
    syntax::Parser::new(unsafe { syntax::tree_sitter_c_sharp() }).parse(&syntax::mask::csharp(src))
})
.with_tree(|file, tree, _| syntax::lexical::project(file, tree));
pub(super) const FSHARP: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::FSharp,
        grammar: Grammar::Native(syntax::tree_sitter_fsharp),
        stages: &Stages {
            nodes: &syntax::extra::dotnet::FSHARP,
            ..Stages::DEFAULT
        },
        prepare: |i| {
            let bytes = syntax::mask::fsharp(i.src);
            i.masked(bytes)
        },
    }),
    true,
);
pub(super) const VISUAL_BASIC_NET: Backend = Backend::new(Extract::File(project), false);
pub(super) const XAML: Backend = Backend::new(Extract::File(project), false);
pub(super) const MSBUILD_PROJECT: Backend = Backend::new(Extract::File(project), false);
pub(super) const RAZOR: Backend = Backend::new(
    Extract::File(|f| {
        let text = String::from_utf8_lossy(&f.content);
        crate::fallback::templates::razor(&f.path, &text, super::document_entity(f, &text))
    }),
    false,
);

fn project(f: &crate::model::File) -> crate::model::Parsed {
    let text = String::from_utf8_lossy(&f.content);
    let mut result = crate::model::Parsed {
        entities: vec![super::document_entity(f, &text)],
        ..Default::default()
    };
    crate::dotnet::parse(&f.path, &f.language, &text, &mut result);
    result
}

const CSHARP_STAGES: Stages = Stages {
    nodes: &syntax::extra::dotnet::CSHARP,
    walk: |v, parsed| {
        // A missing entry distinguishes a symbols-only cache from a
        // successful declaration pass with no bare calls.
        parsed.bare_calls = Some(Box::new(syntax::bare_calls::Facts::new(v.root.has_error())));
        if let (Some(facts), Ok(source)) = (
            parsed.bare_calls.as_deref_mut().filter(|f| !f.unreadable),
            std::str::from_utf8(v.src),
        ) {
            syntax::extra::walk(
                v.root,
                v.src,
                v.nodes,
                Some(&mut |node| facts.record(node, source)),
            )
        } else {
            syntax::extra::walk(v.root, v.src, v.nodes, None)
        }
    },
    ..Stages::DEFAULT
};

// A local function binds from the opening brace of its enclosing block,
// including uses before its declaration. Keep offsets in the original
// member so the caller can match them to its byte-preserving masked text.
pub(crate) fn razor_local_functions<'a>(member: &'a str, mut emit: impl FnMut(usize, &'a str)) {
    use syntax::{tree_sitter_c_sharp, ts_tree_root_node, Parser};
    let mut parser = Parser::new(unsafe { tree_sitter_c_sharp() });
    let source = crate::fallback::templates::member_syntax(member);
    let Some(tree) = parser.parse(&source) else {
        return;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut stack = vec![(root, None)];
    while let Some((node, mut block)) = stack.pop() {
        match node.ty() {
            b"block" | b"switch_body" => block = Some(node.start() + 1),
            b"local_function_statement" => {
                // A standalone method may itself parse as a top-level
                // function. Only declarations inside its body are local.
                if let (Some(scope), Some(id)) = (block, node.field(b"name")) {
                    if let Some(name) = member.get(id.start()..id.end()) {
                        emit(scope, name.trim_start_matches('@'));
                    }
                }
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().map(|child| (child, block)));
    }
}

// The synthetic class occupies exactly one line, so the same offset
// correction as protobuf maps declarations and diagnostics back to Razor.
pub(crate) fn razor_members(path: &str, src: &[u8]) -> syntax::Parsed {
    use syntax::{mask, tree_sitter_c_sharp, ParseMode};
    syntax::parse_masked(
        path,
        src,
        (mask::csharp(src).into(), None),
        (
            Language::CSharp,
            unsafe { tree_sitter_c_sharp() },
            &Stages {
                nodes: &syntax::extra::dotnet::RAZOR,
                ..CSHARP_STAGES
            },
        ),
        1,
        ParseMode::Source,
        None,
    )
}
