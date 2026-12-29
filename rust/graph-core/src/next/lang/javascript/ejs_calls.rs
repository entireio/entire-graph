//! Each EJS view has its own lexical environment. Keep only offsets of
//! proven direct calls while the matching JavaScript tree is alive.
use super::{remove_reassigned, text, visit_bindings, Span};
use crate::syntax::{parse_tree, ts_tree_root_node, ParseMode};
use std::collections::HashMap;

pub(crate) fn parse(
    path: &str,
    src: &[u8],
    calls: &mut Vec<(usize, usize, usize)>,
) -> crate::model::Parsed {
    let mut tree = None;
    let parsed = parse_tree(path, "JavaScript", src, ParseMode::Source, Some(&mut tree));
    let Some(tree) = tree.filter(|_| parsed.failures.is_empty()) else {
        return parsed;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let functions: Vec<_> = root
        .children()
        .into_iter()
        .filter(|node| node.ty() == b"function_declaration")
        .collect();
    if functions.is_empty() {
        return parsed;
    }
    let mut targets = HashMap::new();
    for f in &functions {
        if let Some(name) = f.field(b"name") {
            targets.insert(text(src, name).to_owned(), f.start());
        }
    }
    // A second program-level declaration, assignment or shadowing binding
    // can change the result of a bare identifier call. Ignore ambiguous uses.
    let mut shadows = HashMap::<_, Vec<Span>>::new();
    visit_bindings(root, src, true, |name, scope, decl| {
        if let Some(&at) = targets.get(name) {
            if scope.0 >= 0 {
                shadows.entry(name).or_default().push(scope);
            } else if decl != Some(at) {
                targets.remove(name);
            }
        }
    });
    remove_reassigned(root, src, &mut targets);
    for owner in functions {
        let mut stack: Vec<_> = owner.field(b"body").into_iter().collect();
        while let Some(node) = stack.pop() {
            // Never attribute a nested callable's body to the outer function.
            if matches!(
                node.ty(),
                b"function_declaration"
                    | b"generator_function_declaration"
                    | b"function"
                    | b"function_expression"
                    | b"generator_function"
                    | b"arrow_function"
                    | b"method_definition"
                    | b"class"
                    | b"class_declaration"
                    | b"with_statement"
            ) {
                continue;
            }
            stack.extend(node.children().into_iter().rev());
            if node.ty() != b"call_expression" {
                continue;
            }
            let Some(id) = node.field(b"function").filter(|n| n.ty() == b"identifier") else {
                continue;
            };
            let name = text(src, id);
            if let Some(&to) = targets.get(name) {
                if !shadows
                    .get(name)
                    .is_some_and(|scopes| scopes.iter().any(|s| s.contains(id.start())))
                {
                    calls.push((owner.start(), to, id.start_line()));
                }
            }
        }
    }
    parsed
}
