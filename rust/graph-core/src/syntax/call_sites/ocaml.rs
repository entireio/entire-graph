//! OCaml patterns introduce values, not new global call targets. Exclude
//! each use before the resolver coalesces applications by spelling.
use super::*;

type Binding<'a> = (&'a [u8], usize, usize);

fn bind<'a>(pattern: Node, src: &'a [u8], scope: Range<usize>, bindings: &mut Vec<Binding<'a>>) {
    let mut stack = vec![pattern];
    while let Some(node) = stack.pop() {
        match node.ty() {
            // Let patterns use value_name, parameters and arms use value_pattern.
            b"value_pattern" | b"value_name" => {
                bindings.push((node.text(src), scope.start, scope.end));
            }
            // In {helper} the field itself binds helper. In {helper = f}
            // only the pattern on the right binds a name.
            b"field_pattern" if !node.all_children().iter().any(|c| c.ty() == b"=") => {
                if let Some(name) = node
                    .child(b"field_path")
                    .and_then(|p| p.child(b"field_name"))
                {
                    bindings.push((name.text(src), scope.start, scope.end));
                }
            }
            _ => stack.extend(node.children()),
        }
    }
}

pub(super) fn exclude<'a>(
    node: Node,
    src: &'a [u8],
    children: &[Node],
    bindings: &mut Vec<Binding<'a>>,
    ranges: &mut Vec<Range<usize>>,
) -> bool {
    match node.ty() {
        b"value_definition" => {
            // All members of a nonrecursive group see the old bindings
            // in their initializers. A recursive group binds throughout.
            let local = node.parent().filter(|p| p.ty() == b"let_expression");
            let recursive = node.all_children().iter().any(|n| n.ty() == b"rec");
            if local.is_some() || recursive {
                let start = if recursive { node.start() } else { node.end() };
                let end = local.unwrap_or(node).end();
                // Only the first member of a file-level group has a
                // symbol. Keep it available to nested callers such as
                // object methods. The resolver handles self-recursion.
                let mut members = children.iter().filter(|n| n.ty() == b"let_binding");
                if local.is_none() {
                    members.next();
                }
                for binding in members {
                    if let Some(pattern) = binding.field(b"pattern") {
                        bind(pattern, src, start..end, bindings);
                    }
                }
            }
        }
        b"parameter" | b"match_case" | b"let_binding" => {
            if let Some(pattern) = node.field(b"pattern") {
                ranges.push(pattern.start()..pattern.end());
                if node.ty() == b"match_case" {
                    // Includes the guard, but expires before the next arm.
                    bind(pattern, src, pattern.end()..node.end(), bindings);
                } else if node.ty() == b"parameter" {
                    if let Some(owner) = node.parent() {
                        bind(pattern, src, node.end()..owner.end(), bindings);
                    }
                }
            }
        }
        b"for_expression" => {
            if let (Some(name), Some(body)) = (node.field(b"name"), node.child(b"do_clause")) {
                ranges.push(name.start()..name.end());
                bind(name, src, body.start()..body.end(), bindings);
            }
        }
        b"value_path" => {
            return bindings.iter().rev().any(|&(name, start, end)| {
                start <= node.start() && node.start() < end && name == node.text(src)
            });
        }
        _ => {}
    }
    false
}
