//! Preserve C ABI eligibility and C++ declaration ownership while the
//! tree is alive. Neither can be inferred reliably from rendered signatures.
use super::*;

extern "C" {
    fn ts_node_parent(n: Node) -> Node;
}

fn ancestors(n: Node) -> impl Iterator<Item = Node> {
    std::iter::successors(Some(n), |&node| {
        let p = unsafe { ts_node_parent(node) };
        (!p.id.is_null()).then_some(p)
    })
    .skip(1)
}

pub(super) fn owners(declaration: Node, scope: &str, src: &[u8], qualified: bool) -> Vec<String> {
    let immediate = scope.rsplit('.').next().unwrap_or(scope);
    let mut parts = vec![immediate.to_owned()];
    let mut skipped = false;
    for n in ancestors(declaration) {
        if !matches!(
            n.ty(),
            b"namespace_definition" | b"class_specifier" | b"struct_specifier"
        ) {
            continue;
        }
        let Some(token) = n.field(b"name") else {
            continue;
        };
        if qualified && token.ty() == b"qualified_identifier" {
            // The scope already includes the leaf of e.g. inner::Box.
            // Record that owner once, without template arguments or comments.
            let Some(path) = namespaces::cpp_path(token, src) else {
                return Vec::new();
            };
            if !skipped && path.rsplit('.').next() == Some(immediate) {
                parts.pop();
                skipped = true;
            }
            parts.push(path.trim_start_matches('.').replace('.', "::"));
            if path.starts_with('.') {
                break;
            }
            continue;
        }
        let name = text(token, src);
        if name.is_empty() {
            continue;
        }
        if !skipped && name == immediate {
            skipped = true;
            continue;
        }
        if n.ty() == b"namespace_definition" && n.all_children().iter().any(|c| c.ty() == b"inline")
        {
            parts.push(format!("\0{name}"));
        } else {
            parts.push(name.into());
        }
    }
    parts.reverse();
    vec![parts.join("::")]
}

pub(super) fn definition(n: Node, src: &[u8]) -> Option<String> {
    let mut decl = n.field(b"declarator")?;
    while decl.ty() != b"function_declarator" {
        decl = decl.field(b"declarator")?;
    }
    let name = decl.field(b"declarator")?;
    if name.ty() != b"qualified_identifier" {
        return None;
    }
    let name = text(name, src);
    if let Some(global) = name.strip_prefix("::") {
        return Some(global.trim().into());
    }
    let mut parts = vec![name];
    for ns in ancestors(n).filter(|n| n.ty() == b"namespace_definition") {
        if let Some(token) = ns.field(b"name") {
            parts.push(text(token, src));
        }
    }
    parts.reverse();
    Some(parts.join("::"))
}

fn contains_pointer(n: Node) -> bool {
    let mut stack = vec![n];
    while let Some(node) = stack.pop() {
        if matches!(
            node.ty(),
            b"pointer_declarator" | b"abstract_pointer_declarator"
        ) {
            return true;
        }
        stack.extend(node.children());
    }
    false
}

fn valid_aggregate(n: Node, src: &[u8]) -> bool {
    // An ordinary struct still belongs to the C ABI in a mixed C++ header.
    // Ask the pinned C grammar to reject C++-only aggregate syntax first.
    let mut decl = n.text(src).to_vec();
    decl.extend_from_slice(b";\n");
    let Some(tree) = Parser::new(unsafe { tree_sitter_c() }).parse(&decl) else {
        return false;
    };
    if unsafe { ts_tree_root_node(tree.0) }.has_error() {
        return false;
    }
    let mut stack = vec![n];
    while let Some(node) = stack.pop() {
        match node.ty() {
            b"access_specifier"
            | b"template_declaration"
            | b"alias_declaration"
            | b"using_declaration"
            | b"function_definition"
            | b"storage_class_specifier" => return false,
            b"field_declaration"
                if node.field(b"declarator").is_none()
                    && node.children().into_iter().any(|c| {
                        matches!(
                            c.ty(),
                            b"struct_specifier" | b"union_specifier" | b"class_specifier"
                        ) && c.field(b"name").is_some()
                    }) =>
            {
                return false
            }
            b"function_declarator" => {
                if !contains_pointer(node) {
                    return false;
                };
                continue;
            }
            _ => {}
        }
        stack.extend(node.children());
    }
    true
}

pub(super) fn c_scope(n: Node, src: &[u8], in_c: bool) -> bool {
    match n.ty() {
        b"linkage_specification" => n.field(b"value").is_some_and(|v| text(v, src) == "\"C\""),
        _ if !in_c => false,
        b"namespace_definition"
        | b"class_specifier"
        | b"class_declaration"
        | b"alias_declaration"
        | b"using_declaration" => false,
        b"struct_specifier" | b"union_specifier" => valid_aggregate(n, src),
        b"enum_specifier" => !n
            .all_children()
            .iter()
            .any(|c| matches!(c.ty(), b"class" | b"struct")),
        _ => true,
    }
}
