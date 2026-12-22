// Inspect the SFC's existing script tree. Only the default export's own
// options supply instance methods, including when the export lives in JS.
use super::*;
use std::collections::HashMap;

fn watcher(mut value: Node, src: &[u8]) -> Option<String> {
    if value.ty() == b"object" {
        value = value
            .children()
            .into_iter()
            .find(|n| n.field(b"key").is_some_and(|k| k.text(src) == b"handler"))?
            .field(b"value")?;
    }
    if value.ty() != b"string" || value.end() <= value.start() + 2 {
        return None;
    }
    Some(String::from_utf8_lossy(&src[value.start() + 1..value.end() - 1]).into_owned())
}

fn binding(
    entities: &mut Vec<Entity>,
    node: Node,
    key: Option<Node>,
    src: &[u8],
    vue: Option<VueDeclaration>,
) {
    let Some(key) = key.filter(|k| matches!(k.ty(), b"identifier" | b"property_identifier")) else {
        return;
    };
    let name = String::from_utf8_lossy(key.text(src)).into_owned();
    let block = String::from_utf8_lossy(node.text(src));
    let mut e = Entity {
        vue: vue.map(Box::new),
        kind: "variable".into(),
        signature: name.clone(),
        name_line: declaration_name_line(node, &name, src),
        name,
        start_line: unsafe { ts_node_start_point(node).row as usize + 1 },
        end_line: unsafe { ts_node_end_point(node).row as usize + 1 },
        source_start_byte: node.start(),
        source_end_byte: node.end(),
        body_hash: hash(&normalize(&block)),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, &block);
    entities.push(e);
}

pub(super) fn declarations(root: Node, src: &[u8], inline: bool, entities: &mut Vec<Entity>) {
    let at: HashMap<_, _> = entities
        .iter()
        .enumerate()
        .map(|(i, e)| (e.source_start_byte, i))
        .collect();
    for stmt in root.children() {
        let export = stmt.ty() == b"export_statement";
        let decl = if export {
            stmt.field(b"declaration")
        } else {
            Some(stmt)
        };
        if let Some(decl) =
            decl.filter(|n| matches!(n.ty(), b"lexical_declaration" | b"variable_declaration"))
        {
            for n in decl.children() {
                let Some(call) = n.field(b"value").filter(|n| n.ty() == b"call_expression") else {
                    continue;
                };
                match call.field(b"function").map(|n| n.text(src)) {
                    Some(b"defineModel") if inline && !export => {
                        binding(entities, n, n.field(b"name"), src, None)
                    }
                    Some(b"defineStore") if export => {
                        if let Some(&i) = at.get(&n.start()) {
                            entities[i].vue = Some(Box::new(VueDeclaration::Store))
                        }
                    }
                    _ => {}
                }
            }
        }
        if !export {
            continue;
        }
        let Some(mut obj) = stmt.field(b"value") else {
            continue;
        };
        if obj.ty() == b"call_expression"
            && obj
                .field(b"function")
                .is_some_and(|f| f.text(src) == b"defineComponent")
        {
            let Some(arg) = obj
                .field(b"arguments")
                .and_then(|a| a.children().into_iter().next())
            else {
                continue;
            };
            obj = arg;
        }
        if obj.ty() != b"object" {
            continue;
        }
        for option in obj.children() {
            if option.ty() == b"method_definition" {
                if let Some(&i) = at.get(&option.start()) {
                    entities[i].vue = Some(Box::new(VueDeclaration::Method))
                }
                continue;
            }
            let Some(key) = option.field(b"key") else {
                continue;
            };
            let section = key.text(src);
            if !matches!(section, b"computed" | b"methods" | b"watch") {
                continue;
            }
            let Some(group) = option.field(b"value").filter(|n| n.ty() == b"object") else {
                continue;
            };
            for item in group.children() {
                if item.ty() == b"method_definition" {
                    if let Some(&i) = at.get(&item.start()) {
                        entities[i].vue = Some(Box::new(if section == b"computed" {
                            VueDeclaration::Computed
                        } else {
                            VueDeclaration::Method
                        }))
                    }
                } else if inline && section == b"watch" {
                    if let Some(handler) = item.field(b"value").and_then(|v| watcher(v, src)) {
                        binding(
                            entities,
                            item,
                            item.field(b"key"),
                            src,
                            Some(VueDeclaration::Watch(handler)),
                        )
                    }
                }
            }
        }
    }
}
