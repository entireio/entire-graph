use super::{Backend, Extract, Grammar, Language, Stages, TreeReader};
use crate::syntax;

pub(super) const BASH: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Bash,
        grammar: Grammar::Native(syntax::tree_sitter_bash),
        stages: &Stages {
            walk: |v, _| syntax::secondary::walk::<syntax::secondary::Bash>(v.root, v.src),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const ZSH: Backend = Backend::new(
    Extract::Tree(TreeReader {
        language: Language::Zsh,
        grammar: Grammar::Native(syntax::tree_sitter_zsh),
        stages: &Stages {
            // Anonymous blocks have a body but no name. Fallback name
            // discovery may otherwise pick the first command in the body.
            finish: Some(|view, parsed| {
                if !view.src.contains(&b'(') || parsed.entities.is_empty() {
                    return;
                }
                let mut anonymous = std::collections::HashSet::new();
                let mut pending = vec![view.root];
                while let Some(node) = pending.pop() {
                    if node.ty() == b"function_definition" && node.field(b"name").is_none() {
                        anonymous.insert(node.start());
                    }
                    pending.extend(node.children());
                }
                parsed.entities.retain(|entity| {
                    entity.kind != "function" || !anonymous.contains(&entity.source_start_byte)
                });
            }),
            ..Stages::DEFAULT
        },
        prepare: |i| i.native(),
    }),
    true,
);
pub(super) const POWERSHELL: Backend =
    Backend::new(Extract::Text(syntax::powershell::parse), false);

#[test]
fn anonymous_zsh_blocks_never_define_an_open_parenthesis() {
    let src = b"named() { print named; }\n() { named; }\nnamed\n";
    let parsed = crate::syntax::parse("sample.zsh", "Zsh", src);
    let names = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "function")
        .map(|e| e.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["named"]);
}
