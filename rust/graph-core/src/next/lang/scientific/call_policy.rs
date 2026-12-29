use super::*;
use std::collections::HashMap;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "R" => Rules::validated(),
        "Julia" => Rules {
            validate: Some(validate),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

fn validate(root: Node, src: &[u8], facts: &mut Validation) {
    let mut bound = HashMap::new();
    specialists::walk(root, |node, scope_end, stack| {
        match node.ty() {
            b"quote_statement"
            | b"quote_expression"
            | b"let_statement"
            | b"arrow_function_expression"
            | b"macrocall_expression" => return false,
            b"function_definition" => *scope_end = node.end(),
            b"signature" | b"local_statement" => {
                bind(node, src, *scope_end, &mut bound);
                return false;
            }
            b"assignment" => {
                // The left-hand call of f(x) = ... declares a method.
                let mut children = node.children().into_iter();
                if let Some(lhs) = children.next() {
                    if lhs.ty() == b"call_expression" {
                        *scope_end = node.end();
                    }
                    bind(lhs, src, *scope_end, &mut bound);
                }
                stack.extend(children.rev().map(|n| (n, *scope_end)));
                return false;
            }
            b"call_expression" => {
                if let Some(name) = node.children().first().filter(|n| n.ty() == b"identifier") {
                    if !bound
                        .get(name.text(src))
                        .is_some_and(|&end| name.start() < end)
                    {
                        facts.specialists.insert(name.text(src), *name);
                    }
                }
            }
            _ => {}
        }
        true
    });
}

fn bind<'a>(pattern: Node, src: &'a [u8], end: usize, bound: &mut HashMap<&'a [u8], usize>) {
    let mut stack = vec![pattern];
    while let Some(n) = stack.pop() {
        if matches!(n.ty(), b"value_pattern" | b"identifier") {
            let previous = bound.entry(n.text(src)).or_default();
            *previous = (*previous).max(end);
        } else {
            stack.extend(n.children());
        }
    }
}
