//! OCaml patterns introduce values, not new global call targets. Exclude
//! each use before the resolver coalesces applications by spelling, unless
//! a local open nearer than the binding may provide the name: the resolver
//! then walks the scopes from the use outward.
use super::*;

/// A name and where it is in effect. An empty name marks a local open.
pub(in crate::syntax) type Binding<'a> = (&'a [u8], usize, usize);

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

/// The patterns a binding form binds, each with the code it is in effect
/// for, and whether its value names are local values: a `let p = e1 in e2`
/// binds in `e2`, a `let rec` group in the whole expression, a parameter in
/// the body, a match or `try` case in that case, a `for` variable in the
/// loop body. A `let` of the file or of a structure binds from the end of
/// the item to the end of the structure. Private structures bind every
/// value locally, including every member of a recursive group.
/// Report the spans of split groups to the module resolver.
/// `parent` gives the node's parent, asked only for a binding form.
pub(in crate::syntax) fn patterns(
    node: Node,
    parent: impl Fn() -> Option<Node>,
    children: &[Node],
    src: &[u8],
    mut group: impl FnMut(usize, Range<usize>, bool),
) -> Vec<(Node, Range<usize>, bool)> {
    let mut out = Vec::new();
    match node.ty() {
        b"value_definition" => {
            let parent = parent();
            let local = match parent.and_then(|p| ocaml_modules::structure_item(node, p, src)) {
                Some(ocaml_modules::StructureItem::Private) => parent,
                Some(ocaml_modules::StructureItem::Group(members)) => {
                    let recursive = node.all_children().iter().any(|n| n.ty() == b"rec");
                    for member in members {
                        group(member.keyword.start(), node.start()..node.end(), recursive);
                    }
                    // These simple names all have symbols. None is a local
                    // value or a pattern binding a first-class module.
                    return out;
                }
                None => parent.filter(|p| p.ty() == b"let_expression"),
            };
            let recursive = node.all_children().iter().any(|n| n.ty() == b"rec");
            let scope = match (local, recursive) {
                (Some(local), false) => node.end()..local.end(),
                (Some(local), true) => node.start()..local.end(),
                (None, true) => node.start()..node.end(),
                (None, false) => node.end()..parent.map_or(node.end(), Node::end),
            };
            let members = children.iter().filter(|n| n.ty() == b"let_binding");
            for (i, binding) in members.enumerate() {
                if let Some(pattern) = binding.field(b"pattern") {
                    let values = local.is_some() || recursive && i > 0;
                    out.push((pattern, scope.clone(), values));
                }
            }
        }
        b"structure" if ocaml_modules::structure_owner(node).is_none() => {
            // The group itself is covered above. In a file-level include
            // or open, an unsplit `and` hides an outer function after the
            // group, until the next declaration with its own symbol. Walk
            // backwards once so each group need not scan all later items.
            let mut next = std::collections::HashMap::new();
            for item in children
                .iter()
                .rev()
                .filter(|n| n.ty() == b"value_definition")
            {
                let recursive = item.all_children().iter().any(|n| n.ty() == b"rec");
                let bindings = item.children();
                let bindings = bindings.iter().filter(|b| b.ty() == b"let_binding");
                for (i, binding) in bindings.enumerate() {
                    let Some(name) = binding
                        .field(b"pattern")
                        .filter(|p| p.ty() == b"value_name")
                    else {
                        continue;
                    };
                    if i == 0 {
                        let start = if recursive { item.start() } else { item.end() };
                        next.insert(name.text(src), start);
                    } else if recursive {
                        let end = next.get(name.text(src)).copied().unwrap_or(node.end());
                        out.push((name, item.end()..end, true));
                    }
                }
            }
        }
        b"parameter" => {
            if let Some(owner) = parent() {
                let scope = node.end()..owner.end();
                match node.field(b"pattern") {
                    Some(pattern) => out.push((pattern, scope, true)),
                    // A punned label, `~make` or `?(make = e)`, binds its
                    // name; its default expression binds nothing.
                    None => {
                        let names = node.children().into_iter();
                        for name in names.filter(|c| c.ty() == b"value_pattern") {
                            out.push((name, scope.clone(), true));
                        }
                        out.push((node, scope, false));
                    }
                }
            }
        }
        b"match_case" => {
            if let Some(pattern) = node.field(b"pattern") {
                // Includes the guard, but expires before the next arm.
                out.push((pattern, pattern.end()..node.end(), true));
            }
        }
        b"for_expression" => {
            if let (Some(name), Some(body)) = (node.field(b"name"), node.child(b"do_clause")) {
                out.push((name, body.start()..body.end(), true));
            }
        }
        _ => {}
    }
    out
}

pub(in crate::syntax) fn bind<'a>(
    pattern: Node,
    src: &'a [u8],
    scope: Range<usize>,
    bindings: &mut Vec<Binding<'a>>,
) {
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
    for (pattern, scope, values) in patterns(node, || node.parent(), children, src, |_, _, _| {}) {
        if values {
            bind(pattern, src, scope, bindings);
        }
    }
    match node.ty() {
        b"parameter" | b"match_case" | b"let_binding" => {
            if let Some(pattern) = node.field(b"pattern") {
                ranges.push(pattern.start()..pattern.end());
            }
        }
        b"for_expression" => {
            if let (Some(name), Some(_)) = (node.field(b"name"), node.child(b"do_clause")) {
                ranges.push(name.start()..name.end());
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
