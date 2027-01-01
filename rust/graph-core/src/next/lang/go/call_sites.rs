use super::*;

// The end of the block a Go local belongs to. A package-level var has
// none: it is a package member, which the resolver handles.
pub(super) fn go_scope_end(n: Node) -> Option<usize> {
    let mut p = n.parent();
    while let Some(node) = p {
        match node.ty() {
            b"source_file" => return None,
            b"block"
            | b"for_statement"
            | b"if_statement"
            | b"expression_switch_statement"
            | b"type_switch_statement"
            | b"select_statement"
            | b"expression_case"
            | b"type_case"
            | b"default_case"
            | b"communication_case"
            | b"func_literal"
            | b"function_declaration"
            | b"method_declaration" => return Some(node.end()),
            _ => p = node.parent(),
        }
    }
    None
}
