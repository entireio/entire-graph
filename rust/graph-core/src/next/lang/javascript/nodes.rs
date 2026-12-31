use super::*;

// A symbol container spans all its nested blocks. Capture the lexical
// extent while the tree is alive, except for function-scoped var bindings.
fn enclosing_js_block(mut node: Node) -> std::ops::Range<u32> {
    loop {
        node = unsafe { ts_node_parent(node) };
        if node.id.is_null() || node.ty() == b"variable_declaration" {
            return 0..0;
        }
        if matches!(
            node.ty(),
            b"statement_block" | b"switch_body" | b"for_statement" | b"for_in_statement"
        ) {
            return node.start() as u32..node.end() as u32;
        }
    }
}

fn javascript_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    if e.local && row.kind == Kind::Function {
        e.js_block = enclosing_js_block(n);
    } else if matches!(n.ty(), b"method_definition" | b"pair") && row.kind == Kind::Method {
        // Only a direct object method belongs to the variable binding.
        let body = unsafe { ts_node_parent(n) };
        if !body.id.is_null() && body.ty() == b"object" {
            let decl = unsafe { ts_node_parent(body) };
            if !decl.id.is_null() && decl.ty() == b"variable_declarator" {
                e.js_object_owner = decl.start() as u32;
            }
        }
    } else {
        return e;
    }
    finish_metadata(src, e)
}

pub(in crate::syntax) const JAVASCRIPT: Rules = Rules {
    metadata: javascript_metadata,
    ..Rules::DEFAULT
};

pub(in crate::syntax) const TYPESCRIPT: Rules = Rules {
    metadata: javascript_metadata,
    ..Rules::DEFAULT
};
