//! TypeScript references by callable. Keep source offsets so generic bindings
//! are tested at the use, including in arrow initializers and their annotations.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Position {
    Parameter,
    Result,
    Other,
    Body,
}

pub(crate) struct Use<'a> {
    pub spelling: &'a str,
    pub at: usize,
    pub position: Position,
    pub value: bool,
}

pub(crate) type Uses<'a> = HashMap<(usize, usize), Vec<Use<'a>>>;

pub(crate) fn collect(file: &File) -> Option<Uses<'_>> {
    let tree = js_scopes::Scan::parse_tree(file, None)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut uses: Uses = file
        .symbols
        .iter()
        .filter(|s| matches!(s.kind.as_str(), "method" | "function"))
        .map(|s| ((s.source_start_byte, s.source_end_byte), Vec::new()))
        .collect();
    let mut stack = root.children();
    while let Some(node) = stack.pop() {
        if let Some(out) = uses.get_mut(&(node.start(), node.end())) {
            callable(node, &file.content, out);
        }
        stack.extend(node.children());
    }
    if uses.values().flatten().any(|site| site.value) {
        let shadowed = js_scopes::value_shadows(root, &file.content);
        for sites in uses.values_mut() {
            sites.retain(|site| {
                !site.value
                    || !shadowed(
                        site.spelling.split('.').next().unwrap_or_default().trim(),
                        site.at,
                    )
            });
        }
    }
    Some(uses)
}

fn callable<'a>(node: Node, src: &'a [u8], out: &mut Vec<Use<'a>>) {
    let function = node.function_value().unwrap_or(node);
    let mut stack = vec![(function, Position::Other)];
    // A typed variable may have an outer function type as well as an initializer.
    if node.id != function.id {
        if let Some(annotation) = node.field(b"type") {
            stack.push((annotation, Position::Parameter));
        }
    }
    let body = function.field(b"body");
    let params = function.field(b"parameters");
    let result = function.field(b"return_type");
    let mut record = |n: Node, position, value| {
        if !n.has_error() {
            if let Ok(spelling) = std::str::from_utf8(n.text(src)) {
                out.push(Use {
                    spelling,
                    at: n.start(),
                    position,
                    value,
                });
            }
        }
    };
    while let Some((n, mut position)) = stack.pop() {
        if body.is_some_and(|b| b.id == n.id) {
            position = Position::Body;
        } else if result.is_some_and(|r| r.id == n.id) {
            position = Position::Result;
        }
        match n.ty() {
            b"type_identifier" | b"nested_type_identifier" => {
                record(n, position, false);
                continue;
            }
            b"type_query" => {
                if let Some(value) = n
                    .children()
                    .into_iter()
                    .find(|v| matches!(v.ty(), b"identifier" | b"member_expression"))
                {
                    record(value, position, true);
                }
            }
            b"new_expression" => {
                if let Some(value) = n
                    .field(b"constructor")
                    .filter(|v| matches!(v.ty(), b"identifier" | b"member_expression"))
                {
                    record(value, position, true);
                }
            }
            // Nested declarations own their references. A type parameter's
            // constraint and default can name types, but its name is a binding.
            b"class_declaration"
            | b"abstract_class_declaration"
            | b"generator_function_declaration"
            | b"class"
            | b"interface_declaration"
            | b"function_declaration"
            | b"function_expression"
            | b"arrow_function"
            | b"method_definition"
            | b"generator_function"
                if n.id != function.id =>
            {
                continue
            }
            b"type_parameter" | b"type_alias_declaration" => {
                let name = n.field(b"name");
                stack.extend(
                    n.children()
                        .into_iter()
                        .filter(|c| !name.is_some_and(|v| v.id == c.id))
                        .map(|c| (c, position)),
                );
                continue;
            }
            _ => {}
        }
        if params.is_some_and(|p| p.id == n.id) {
            for param in n.children() {
                let annotation = param.field(b"type");
                for child in param.children() {
                    let role = if annotation.is_some_and(|a| a.id == child.id) {
                        Position::Parameter
                    } else {
                        Position::Other
                    };
                    stack.push((child, role));
                }
            }
        } else {
            stack.extend(n.children().into_iter().map(|c| (c, position)));
        }
    }
}
