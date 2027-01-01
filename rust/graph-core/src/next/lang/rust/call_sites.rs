use super::*;

// Rust let bindings enter scope after the initializer. Parameters and
// closure arguments cover their body. Preserve the byte ranges of nested
// functions separately from the local values they may shadow.
pub(super) fn rust_calls(root: Node, src: &[u8], facts: &mut Validation) {
    let mut locals = std::collections::HashMap::<&[u8], Vec<Range<usize>>>::new();
    let mut stack = vec![(root, root.end())];
    while let Some((node, mut end)) = stack.pop() {
        let mut bind = |pattern: Node, scope: Range<usize>| {
            let mut parts = vec![pattern];
            while let Some(part) = parts.pop() {
                match part.ty() {
                    b"identifier" | b"shorthand_field_identifier" => {
                        locals
                            .entry(part.text(src))
                            .or_default()
                            .push(scope.clone());
                    }
                    b"parameter" => parts.extend(part.field(b"pattern")),
                    _ => parts.extend(part.children()),
                }
            }
        };
        match node.ty() {
            b"block" => end = node.end(),
            b"function_item" | b"closure_expression" => {
                if let Some(name) = node.field(b"name") {
                    facts.excluded.push(name.start()..name.end());
                }
                if let (Some(params), Some(body)) = (node.field(b"parameters"), node.field(b"body"))
                {
                    bind(params, body.start()..body.end());
                }
            }
            b"let_declaration" => {
                if let Some(pattern) = node.field(b"pattern") {
                    bind(pattern, node.end()..end);
                }
            }
            b"let_condition" => {
                // The initializer can still call the outer name. A successful
                // match binds the rest of a let chain and the true branch,
                // never the else branch or code following the loop.
                let Some(pattern) = node.field(b"pattern") else {
                    continue;
                };
                let mut parent = node.parent();
                if parent.is_some_and(|n| n.ty() == b"let_chain") {
                    parent = parent.and_then(Node::parent);
                }
                if let Some(body) = parent.and_then(|n| match n.ty() {
                    b"if_expression" => n.field(b"consequence"),
                    b"while_expression" => n.field(b"body"),
                    _ => None,
                }) {
                    bind(pattern, node.end()..body.end());
                }
            }
            b"for_expression" | b"match_arm" => {
                if let (Some(pattern), Some(body)) = (
                    node.field(b"pattern"),
                    node.field(b"body").or_else(|| node.field(b"value")),
                ) {
                    bind(pattern, body.start()..body.end());
                }
            }
            b"call_expression" => {
                if let Some(mut callee) = node.field(b"function") {
                    if callee.ty() == b"generic_function" {
                        if let Some(function) = callee.field(b"function") {
                            callee = function;
                        }
                    }
                    if callee.ty() == b"identifier" {
                        if let Some(scopes) = locals.get_mut(callee.text(src)) {
                            while scopes
                                .last()
                                .is_some_and(|range| range.end <= callee.start())
                            {
                                scopes.pop();
                            }
                            if scopes
                                .iter()
                                .rev()
                                .any(|range| range.contains(&callee.start()))
                            {
                                facts.bindings.insert(callee.start(), None);
                            }
                        }
                    } else if callee.ty() == b"scoped_identifier" {
                        facts.excluded.push(callee.start()..callee.end());
                    }
                }
            }
            b"line_comment"
            | b"block_comment"
            | b"string_literal"
            | b"raw_string_literal"
            | b"char_literal"
            | b"macro_definition" => {
                facts.excluded.push(node.start()..node.end());
                continue;
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().rev().map(|child| (child, end)));
    }
    facts.excluded.sort_unstable_by_key(|r| r.end);
}
