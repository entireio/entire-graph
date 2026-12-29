use super::*;

// A Rust name as written, without the `r#` of a raw identifier.
pub(super) fn rust_name(name: String) -> String {
    match name.strip_prefix("r#") {
        Some(bare) => bare.to_owned(),
        None => name,
    }
}

// Whether a Rust item is exactly `use super::super::*;`, with any visibility.
pub(super) fn rust_glob_super(item: Node, text: &dyn Fn(Node) -> String) -> bool {
    if item.ty() != b"use_declaration" {
        return false;
    }
    let item: String = text(item).chars().filter(|c| !c.is_whitespace()).collect();
    let item = match item.strip_prefix("pub") {
        Some(rest) if rest.starts_with('(') => rest.split_once(')').map_or("", |p| p.1),
        Some(rest) => rest,
        None => &item,
    };
    item == "usesuper::*;"
}

// A Rust path head (`jobs::run()`, `Wrapper::build()`) resolves in the type
// and module namespace, where locals, parameters and `fn`/`const`/`static`
// items do not live. Record only that namespace: generics, and the
// struct, enum, union, trait, type and module items of a block or an
// inline module body. A block-level `use` is itself the binding, which the
// file's use scan supplies, so it does not shadow.
pub(super) fn rust_node(n: Node, out: &mut Scopes, text: &dyn Fn(Node) -> String) {
    let span = n.start()..n.end();
    if n.ty() == b"source_file" {
        for item in n.children() {
            if item.ty() == b"mod_item" {
                if let Some(name) = name_of(item) {
                    out.top_modules.push(rust_name(text(name)));
                }
            }
        }
    }
    if let Some(params) = n.field(b"type_parameters") {
        for p in params.children() {
            // Lifetimes are not type names.
            if let Some(name) = name_of(p).map(text).filter(|n| !n.starts_with('\'')) {
                out.decls.push((span.clone(), name));
            }
        }
    }
    let body = match n.ty() {
        b"block" => Some(n),
        b"mod_item" => {
            let body = n.field(b"body").or_else(|| {
                n.children()
                    .into_iter()
                    .find(|c| c.ty() == b"declaration_list")
            });
            if let (Some(body), Some(name)) = (body, name_of(n)) {
                out.containers.push(Container {
                    span: span.clone(),
                    name: rust_name(text(name)),
                    bases: vec![],
                    file_local: false,
                    arity: 0,
                    members: vec![],
                    properties: vec![],
                    module: true,
                    glob_super: body
                        .children()
                        .into_iter()
                        .any(|c| rust_glob_super(c, text)),
                });
            }
            body
        }
        _ => None,
    };
    for item in body.into_iter().flat_map(|b| b.children()) {
        if matches!(
            item.ty(),
            b"struct_item"
                | b"enum_item"
                | b"union_item"
                | b"mod_item"
                | b"type_item"
                | b"trait_item"
        ) {
            if let Some(name) = name_of(item) {
                out.decls.push((span.clone(), rust_name(text(name))));
            }
        }
    }
}
