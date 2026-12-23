//! Julia binding positions in a callable, corresponding to julia_bindings.go.
use super::*;
use std::collections::HashSet;

/// Distinguish the comma-separated header of "let" and "catch" from their
/// flattened body children. Comments have been blanked in the search view.
fn header_end(node: Node, children: &[Node], masked: &[u8]) -> usize {
    let catch = node.ty() == b"catch_clause";
    let mut cursor = node.start() + if catch { 5 } else { 3 };
    let mut end = 0;
    for child in children {
        if child.ty().ends_with(b"comment") {
            continue;
        }
        let Some(gap) = masked.get(cursor..child.start()) else {
            break;
        };
        if end == 0 {
            if gap.iter().any(|c| matches!(c, b';' | b'\r' | b'\n')) {
                break;
            }
        } else if !gap
            .split(|c| *c == b';')
            .next()
            .unwrap_or_default()
            .contains(&b',')
        {
            break;
        }
        end = child.end();
        cursor = end;
        if catch {
            break;
        }
    }
    end
}

/// A failed scope parse disables only the additional Julia method fallback.
pub(crate) fn bindings<'a>(block: &'a str, masked: &str) -> Option<HashSet<&'a str>> {
    let mut parser = Parser::new(unsafe { tree_sitter_julia() });
    let tree = parser.parse(block.as_bytes())?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let mut out = HashSet::new();
    let mut stack = vec![(root, false)];
    while let Some((n, binding)) = stack.pop() {
        let ty = n.ty();
        if binding && ty == b"identifier" {
            let name = block.get(n.start()..n.end())?.trim();
            if !name.is_empty() {
                out.insert(name);
            }
            continue;
        }
        let children = n.children();
        let header = matches!(ty, b"catch_clause" | b"let_statement")
            .then(|| header_end(n, &children, masked.as_bytes()));
        for (i, c) in children.into_iter().enumerate() {
            let binds = match ty {
                b"typed_expression" if binding => {
                    if i != 0 {
                        continue;
                    }
                    true
                }
                b"argument_list"
                | b"open_tuple"
                | b"parenthesized_expression"
                | b"splat_expression"
                | b"tuple_expression"
                    if binding =>
                {
                    true
                }
                b"assignment"
                | b"compound_assignment_expression"
                | b"for_binding"
                | b"let_binding"
                | b"do_clause"
                | b"arrow_function_expression" => i == 0,
                b"local_statement" => {
                    !matches!(c.ty(), b"assignment" | b"compound_assignment_expression")
                }
                _ => header.is_some_and(|end| c.start() < end),
            };
            stack.push((c, binds));
        }
    }
    Some(out)
}
