//! Each EJS view has its own lexical environment. Keep only offsets of
//! proven direct calls while the matching JavaScript tree is alive.
use super::{remove_reassigned, text, visit_bindings, write_target, Node, Span};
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
    let mut classes = static_members(root, src);
    for (name, (at, _)) in &classes {
        targets.insert(name.clone(), *at);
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
    if !classes.is_empty() {
        // A property write can replace a method without replacing its class.
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            stack.extend(n.children());
            let write = write_target(n).or_else(|| {
                (n.ty() == b"unary_expression"
                    && n.field(b"operator").is_some_and(|op| op.ty() == b"delete"))
                .then(|| n.field(b"argument"))
                .flatten()
            });
            if let Some(id) = write.and_then(|lhs| lhs.field(b"object")) {
                if classes.remove(text(src, id)).is_some() {
                    targets.remove(text(src, id));
                }
            }
        }
    }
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
            let Some(callee) = node.field(b"function") else {
                continue;
            };
            let (id, property) = match callee.ty() {
                b"identifier" => (callee, None),
                b"member_expression" => {
                    let (Some(id), Some(property)) =
                        (callee.field(b"object"), callee.field(b"property"))
                    else {
                        continue;
                    };
                    if id.ty() != b"identifier" || property.ty() != b"property_identifier" {
                        continue;
                    }
                    (id, Some(property))
                }
                _ => continue,
            };
            let name = text(src, id);
            let Some(&at) = targets.get(name) else {
                continue;
            };
            if shadows
                .get(name)
                .is_some_and(|scopes| scopes.iter().any(|s| s.contains(id.start())))
            {
                continue;
            }
            let (to, line) = if let Some(property) = property {
                let Some((_, members)) = classes.get(name) else {
                    continue;
                };
                let Some(&method) = members.get(text(src, property)) else {
                    continue;
                };
                (method, property.start_line())
            } else {
                if classes.contains_key(name) {
                    continue;
                }
                (at, id.start_line())
            };
            calls.push((owner.start(), to, line));
        }
    }
    parsed
}

/// Only simple, explicitly static declarations in this script view qualify.
/// Fields, accessors, computed keys or a class initializer can replace a
/// method, so the class is skipped on any unsupported declaration.
fn static_members(root: Node, src: &[u8]) -> HashMap<String, (usize, HashMap<String, usize>)> {
    let mut classes = HashMap::new();
    'class: for decl in root
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"class_declaration")
    {
        let (Some(name), Some(body)) = (decl.field(b"name"), decl.field(b"body")) else {
            continue;
        };
        let mut members = HashMap::new();
        for method in body.children() {
            if method.ty() == b"comment" {
                continue;
            }
            if method.ty() != b"method_definition" {
                continue 'class;
            }
            let parts = method.all_children();
            if !parts.iter().any(|n| n.ty() == b"static") {
                continue;
            }
            let Some(key) = method
                .field(b"name")
                .filter(|k| k.ty() == b"property_identifier")
            else {
                continue 'class;
            };
            if parts
                .iter()
                .any(|n| matches!(n.ty(), b"get" | b"set" | b"decorator"))
                || members
                    .insert(text(src, key).to_owned(), method.start())
                    .is_some()
            {
                continue 'class;
            }
        }
        if !members.is_empty() {
            classes.insert(text(src, name).to_owned(), (decl.start(), members));
        }
    }
    classes
}
