//! In "export default test ? { ... } : { ... }", each branch has a
//! distinct set of own methods. File-wide lookup cannot distinguish them.
use super::{text, HashMap, Node};

pub(super) fn exported(root: Node, src: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut calls = Vec::new();
    for statement in root.children() {
        if statement.ty() != b"export_statement" {
            continue;
        }
        let Some(value) = statement.field(b"value") else {
            continue;
        };
        match value.ty() {
            b"object" => object(value, src, &mut calls),
            b"ternary_expression" => {
                for field in [b"consequence".as_slice(), b"alternative"] {
                    if let Some(branch) = value.field(field).filter(|n| n.ty() == b"object") {
                        object(branch, src, &mut calls);
                    }
                }
            }
            _ => {}
        }
    }
    calls
}

fn object(n: Node, src: &[u8], calls: &mut Vec<(usize, usize, usize)>) {
    let mut methods = HashMap::new();
    for child in n.children() {
        match child.ty() {
            b"comment" => continue,
            b"method_definition" => (),
            // Spreads and arbitrary keys can replace a declaration.
            _ => return,
        }
        let Some(key) = child
            .field(b"name")
            .filter(|k| k.ty() == b"property_identifier")
        else {
            return;
        };
        if child
            .all_children()
            .iter()
            .any(|n| matches!(n.ty(), b"get" | b"set"))
            || methods.insert(text(src, key), child).is_some()
        {
            return;
        }
    }
    let initial = calls.len();
    for method in n
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"method_definition")
    {
        let mut stack: Vec<_> = method.field(b"body").into_iter().collect();
        while let Some(node) = stack.pop() {
            if matches!(
                node.ty(),
                b"class"
                    | b"class_declaration"
                    | b"method_definition"
                    | b"function"
                    | b"function_expression"
                    | b"function_declaration"
                    | b"generator_function"
                    | b"generator_function_declaration"
            ) {
                continue;
            }
            if super::write_target(node)
                .is_some_and(|lhs| lhs.field(b"object").is_some_and(|o| o.ty() == b"this"))
                || node.ty() == b"unary_expression"
                    && node
                        .field(b"operator")
                        .is_some_and(|op| op.ty() == b"delete")
            {
                calls.truncate(initial);
                return;
            }
            if let Some(callee) = node.field(b"function").filter(|f| {
                node.ty() == b"call_expression"
                    && f.ty() == b"member_expression"
                    && f.field(b"object").is_some_and(|o| o.ty() == b"this")
            }) {
                if let Some(name) = callee.field(b"property") {
                    if let Some(target) = methods.get(text(src, name)) {
                        calls.push((method.start(), target.start(), name.start_line()));
                    }
                }
            }
            stack.extend(node.children().into_iter().rev());
        }
    }
}

#[test]
fn javascript_exported_method_calls_stay_with_their_object() {
    let src = br#"export default useA ? {
        run() { this.save(); function f() { this.save() } },
        save() {}
    } : {
        save() {},
        run() { return () => this.save() }
    }"#;
    let read = |src: &[u8]| {
        let mut parser = super::Parser::new(unsafe { super::super::tree_sitter_javascript() });
        let tree = parser.parse(src).expect("js");
        exported(unsafe { super::ts_tree_root_node(tree.0) }, src)
    };
    let calls = read(src);
    assert_eq!(calls.len(), 2);
    assert!(calls[0].0 < calls[0].1 && calls[0].1 < calls[1].1 && calls[1].1 < calls[1].0);
    for invalid in [
        "export default {run() { this.save() }, ...other, save() {} }",
        "export default {run() { this.save() }, save() {}, save() {} }",
        "export default {run() { this.save = other; this.save() }, save() {} }",
        "export default {run() { this.save() }, get save() { return fn } }",
    ] {
        assert!(read(invalid.as_bytes()).is_empty(), "{invalid}");
    }
}
