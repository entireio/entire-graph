//! OCaml patterns introduce values, not new global call targets. Exclude
//! each use before the resolver coalesces applications by spelling, unless
//! a local open nearer than the binding may provide the name: the resolver
//! then walks the scopes from the use outward.
use super::*;

/// A name and where it is in effect. An empty name marks a local open.
type Binding<'a> = (&'a [u8], usize, usize);

/// The local values the file binds, each with where it is in effect: let
/// bindings in an expression, the members of a recursive group, parameters,
/// match-case and `for` variables.
pub(in crate::syntax) fn locals(root: Node, src: &[u8]) -> Vec<(String, Range<usize>)> {
    let (mut bindings, mut ranges) = (Vec::new(), Vec::new());
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let children = n.children();
        exclude(n, src, &children, &mut bindings, &mut ranges);
        stack.extend(children);
    }
    bindings
        .into_iter()
        .filter(|(name, _, _)| !name.is_empty())
        .map(|(name, start, end)| (String::from_utf8_lossy(name).into_owned(), start..end))
        .collect()
}

/// Where the names a local open brings in are in effect: the expression
/// after `let open M in`, or inside `M.( ... )`.
pub(in crate::syntax) fn opened_scope(n: Node) -> Option<Range<usize>> {
    let open = match n.ty() {
        b"let_open_expression" | b"let_open_class_expression" => b"open_module".as_slice(),
        b"local_open_expression" => b"module_path".as_slice(),
        _ => return None,
    };
    let start = n.children().into_iter().find(|c| c.ty() == open)?.end();
    Some(start..n.end())
}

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
    if let Some(scope) = opened_scope(node) {
        bindings.push((b"", scope.start, scope.end));
    }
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
            // The nearest binding or local open that holds the use decides.
            let nearest = bindings
                .iter()
                .filter(|&&(name, start, end)| {
                    start <= node.start()
                        && node.start() < end
                        && (name.is_empty() || name == node.text(src))
                })
                .max_by_key(|&&(_, start, _)| start);
            return nearest.is_some_and(|&(name, _, _)| !name.is_empty());
        }
        _ => {}
    }
    false
}
