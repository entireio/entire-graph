//! QML's grammar includes JavaScript and typed function declarations. Walk
//! object members, leaving strings, expressions and function bodies alone.
use super::*;
use std::path::Path;

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut result = Parsed::default();
    let mut parser = Parser::new(unsafe { tree_sitter_qmljs::LANGUAGE.into_raw()().cast() });
    let Some(tree) = parser.parse(src) else {
        result.failures.push(diagnostic(
            path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s".into(),
        ));
        return result;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        result.failures.push(diagnostic(
            path,
            "E_PARSE_ERROR",
            syntax_errors(root, src, 0),
        ));
    }
    let Some(object) = root.field(b"root") else {
        return result;
    };
    let object = object.field(b"definition").unwrap_or(object);
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    let base = |node: Node| {
        node.field(b"type_name")
            .map(|n| String::from_utf8_lossy(n.text(src)))
            .unwrap_or_default()
    };
    result.entities.push(blocks::entity(
        object,
        src,
        "component",
        stem.into(),
        format!("component {stem}: {}", base(object)),
    ));

    // Keep the enclosing component index instead of copying its name for
    // every node. A child object is an instance, not a new component type.
    let mut stack = vec![(object, 0)];
    while let Some((node, mut owner)) = stack.pop() {
        let kind = match node.ty() {
            b"ui_inline_component" => "component",
            b"ui_property" => "property",
            b"function_declaration" | b"generator_function_declaration" => "function",
            b"ui_object_definition"
            | b"ui_object_initializer"
            | b"ui_object_definition_binding"
            | b"ui_object_array"
            | b"ui_binding"
            | b"ui_annotated_object_member" => "",
            _ => continue,
        };
        if !kind.is_empty() {
            let Some(name) = node.field(b"name").filter(|n| n.end() > n.start()) else {
                continue;
            };
            let qualified = format!(
                "{}.{}",
                result.entities[owner].name,
                String::from_utf8_lossy(name.text(src))
            );
            let signature = match kind {
                "property" => normalize(&String::from_utf8_lossy(&src[node.start()..name.end()])),
                "component" => format!(
                    "component {}: {}",
                    String::from_utf8_lossy(name.text(src)),
                    node.field(b"component").map(base).unwrap_or_default()
                ),
                _ => node.signature(src),
            };
            let mut entity = blocks::entity(node, src, kind, qualified, signature);
            entity.name_line = unsafe { ts_node_start_point(name).row as usize + 1 };
            if kind == "component" {
                owner = result.entities.len();
            }
            result.entities.push(entity);
            if kind == "function" {
                continue;
            }
        }
        stack.extend(node.children().into_iter().rev().map(|n| (n, owner)));
    }
    result
}
