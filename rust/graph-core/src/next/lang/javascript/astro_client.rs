//! Astro compiles attribute-free scripts as client-side TypeScript. Keep
//! browser-local helpers in their own lexical block. Never append the
//! script text to the front matter or resolve a name between scripts.
use super::{text, visit_bindings, HashMap, Node};
use crate::model::Parsed;
use crate::syntax::{parse_tree, ts_tree_root_node, ParseMode};

pub(crate) fn append(path: &str, source: &[u8], base: usize, lines: usize, out: &mut Parsed) {
    let mut tree = None;
    let mut parsed = parse_tree(
        path,
        "TypeScript",
        source,
        ParseMode::Source,
        Some(&mut tree),
    );
    let valid = parsed.failures.is_empty();
    for diag in parsed.failures.iter_mut().chain(&mut parsed.warnings) {
        diag.file_path = path.to_owned();
    }
    out.failures.append(&mut parsed.failures);
    out.warnings.append(&mut parsed.warnings);
    let Some(tree) = tree.filter(|_| valid) else {
        return;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut arrows = HashMap::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.ty() == b"lexical_declaration"
            && node.field(b"kind").is_some_and(|k| k.ty() == b"const")
        {
            for decl in node.children() {
                let Some(name) = decl.field(b"name").filter(|n| n.ty() == b"identifier") else {
                    continue;
                };
                if let Some(value) = decl.field(b"value").filter(|v| v.ty() == b"arrow_function") {
                    arrows.insert(name.start(), value);
                }
            }
        }
        stack.extend(node.children());
    }
    if arrows.is_empty() {
        return;
    }
    let mut bindings = HashMap::new();
    visit_bindings(root, source, true, |name, _, _| {
        *bindings.entry(name).or_insert(0usize) += 1
    });
    let mut locals = HashMap::new();
    for entity in &parsed.entities {
        if entity.kind != "function"
            || !entity.local
            || entity.js_block.is_empty()
            || bindings.get(entity.name.as_str()) != Some(&1)
        {
            continue;
        }
        let Some(value) = arrows.get(&entity.source_start_byte) else {
            continue;
        };
        let mut local = entity.clone();
        let at = local.source_start_byte;
        local.source_start_byte += base;
        local.source_end_byte += base;
        local.start_line += lines;
        local.end_line += lines;
        if local.name_line > 0 {
            local.name_line += lines;
        }
        if local.declaration_line > 0 {
            local.declaration_line += lines;
        }
        local.js_block.start += base as u32;
        local.js_block.end += base as u32;
        locals.insert(entity.name.as_str(), (at, entity.js_block.clone(), *value));
        out.entities.push(local);
    }
    for (at, block, arrow) in locals.values() {
        let mut stack: Vec<Node> = arrow.field(b"body").into_iter().collect();
        while let Some(node) = stack.pop() {
            if matches!(
                node.ty(),
                b"function"
                    | b"function_expression"
                    | b"function_declaration"
                    | b"arrow_function"
                    | b"method_definition"
                    | b"class"
                    | b"class_declaration"
                    | b"generator_function"
                    | b"generator_function_declaration"
            ) {
                continue;
            }
            if node.ty() == b"call_expression" {
                if let Some(id) = node.field(b"function").filter(|n| n.ty() == b"identifier") {
                    if let Some((target, inner, _)) = locals.get(text(source, id)) {
                        if block == inner && at != target {
                            out.component_calls.push((
                                base + at,
                                base + target,
                                lines + id.start_line(),
                            ));
                        }
                    }
                }
            }
            stack.extend(node.children().into_iter().rev());
        }
    }
    out.component_calls.sort_unstable();
}

#[test]
fn astro_client_calls_stay_in_their_lexical_block() {
    let src = br#"class Menu extends HTMLElement {
        constructor() {
            super()
            const show = (visible:boolean) => { this.hidden = !visible; }
            const update = (e:MediaQueryList) => { show(e.matches); }
            const trap = () => { function nested() {show(true)} }
        }
    }"#;
    let mut parsed = Parsed::default();
    append("Page.astro", src, 77, 4, &mut parsed);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    assert_eq!(parsed.component_calls.len(), 1, "{:?}", parsed.entities);
    let (from, to, line) = parsed.component_calls[0];
    assert!(src[from - 77..].starts_with(b"update"));
    assert!(src[to - 77..].starts_with(b"show"));
    assert_eq!(line, 9);
    let mut shadow = Parsed::default();
    append(
        "Page.astro",
        b"function outer(){const show = ()=>1;const use = (show:any)=>show();}",
        0,
        0,
        &mut shadow,
    );
    assert!(shadow.component_calls.is_empty());
}
