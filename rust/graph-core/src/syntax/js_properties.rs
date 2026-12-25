//! Extract per-class JavaScript and TypeScript instance property types from
//! the syntax tree: declared fields, TypeScript constructor parameter
//! properties, `this.<prop> = ...` assignments, and getters.
use super::{ts_tree_root_node, File, Node};
use std::collections::HashMap;

enum ExprType {
    Typed(String),
    Nullish,
    Unknown,
}

#[derive(Default)]
struct ClassProps {
    // Explicit TS type annotations (field annotation, constructor parameter
    // property, getter return annotation). None means explicitly unknown/any
    // or conflicting explicit annotations.
    declared: HashMap<String, Option<String>>,
    // Inferred from initializers, `this.<prop> = ...` assignments, or getter
    // returns. Some(Some(t)) = unambiguous type, Some(None) = known property
    // with unknown or conflicting inferred type.
    inferred: HashMap<String, Option<String>>,
    // Conflict tracker for inferred types (two distinct non-nullish types).
    conflict: std::collections::HashSet<String>,
    // Deferred `get Foo() { return this.bar; }` aliases within this class.
    getter_aliases: Vec<(String, String)>,
}

impl ClassProps {
    fn record_declared(&mut self, name: String, ty: Option<String>) {
        if name.is_empty() {
            return;
        }
        match self.declared.get(&name) {
            None => {
                self.declared.insert(name, ty);
            }
            Some(existing) if existing == &ty => {}
            Some(_) => {
                self.declared.insert(name, None);
            }
        }
    }

    fn record_uninitialized(&mut self, name: String) {
        if !name.is_empty() {
            self.inferred.entry(name).or_insert(None);
        }
    }

    fn record_inferred(&mut self, name: String, ty: ExprType) {
        if name.is_empty() {
            return;
        }
        match ty {
            ExprType::Nullish => {
                self.inferred.entry(name).or_insert(None);
            }
            ExprType::Unknown => {
                self.conflict.insert(name.clone());
                self.inferred.insert(name, None);
            }
            ExprType::Typed(t) => {
                if self.conflict.contains(&name) {
                    return;
                }
                match self.inferred.get(&name) {
                    Some(Some(existing)) if existing != &t => {
                        self.conflict.insert(name.clone());
                        self.inferred.insert(name, None);
                    }
                    _ => {
                        self.inferred.insert(name, Some(t));
                    }
                }
            }
        }
    }

    fn finish(mut self) -> HashMap<String, Option<String>> {
        let mut out = HashMap::new();
        for (name, ty) in self.inferred {
            out.insert(name, ty);
        }
        for (name, ty) in self.declared {
            out.insert(name, ty);
        }
        for (getter, target) in self.getter_aliases.drain(..) {
            if out.get(&getter).is_some_and(Option::is_some) {
                continue;
            }
            if getter != target {
                if let Some(Some(ty)) = out.get(&target).cloned() {
                    out.insert(getter, Some(ty));
                }
            }
        }
        out
    }
}

fn text<'a>(src: &'a [u8], node: Node) -> &'a str {
    std::str::from_utf8(node.text(src)).unwrap_or("").trim()
}

fn is_valid_type_name(ty: &str) -> bool {
    let last = ty.rsplit('.').next().unwrap_or(ty);
    !last.is_empty() && crate::unicode::capitalised(last)
}

fn extract_type_node(src: &[u8], node: Node) -> Option<String> {
    match node.ty() {
        b"type_annotation" => node
            .children()
            .into_iter()
            .next()
            .and_then(|inner| extract_type_node(src, inner)),
        b"readonly_type" | b"parenthesized_type" => node
            .children()
            .into_iter()
            .next()
            .and_then(|inner| extract_type_node(src, inner)),
        b"type_identifier" | b"identifier" => {
            let name = text(src, node);
            is_valid_type_name(name).then(|| name.to_owned())
        }
        b"nested_type_identifier" => {
            let raw: String = text(src, node)
                .split('.')
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(".");
            is_valid_type_name(&raw).then_some(raw)
        }
        b"generic_type" => node
            .field(b"name")
            .or_else(|| node.children().into_iter().next())
            .and_then(|name| extract_type_node(src, name)),
        b"predefined_type" => None,
        _ => None,
    }
}

fn constructor_name(src: &[u8], node: Node) -> Option<String> {
    match node.ty() {
        b"identifier" | b"type_identifier" => {
            let name = text(src, node);
            is_valid_type_name(name).then(|| name.to_owned())
        }
        b"member_expression" => {
            let mut parts = Vec::new();
            let mut cur = node;
            loop {
                match cur.ty() {
                    b"member_expression" => {
                        let prop = cur.field(b"property")?;
                        parts.push(text(src, prop));
                        cur = cur.field(b"object")?;
                    }
                    b"identifier" => {
                        parts.push(text(src, cur));
                        break;
                    }
                    _ => return None,
                }
            }
            parts.reverse();
            let joined = parts.join(".");
            is_valid_type_name(&joined).then_some(joined)
        }
        _ => None,
    }
}

fn expr_type(
    src: &[u8],
    mut node: Node,
    locals: &HashMap<String, String>,
    returns: Option<&HashMap<&str, Vec<String>>>,
) -> ExprType {
    for _ in 0..8 {
        match node.ty() {
            b"parenthesized_expression" | b"non_null_expression" => {
                if let Some(inner) = node.children().into_iter().next() {
                    node = inner;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    match node.ty() {
        b"null" | b"undefined" => ExprType::Nullish,
        b"identifier" => {
            let name = text(src, node);
            if name == "undefined" {
                return ExprType::Nullish;
            }
            locals
                .get(name)
                .map_or(ExprType::Unknown, |ty| ExprType::Typed(ty.clone()))
        }
        b"as_expression" | b"satisfies_expression" => {
            let ty = node
                .children()
                .into_iter()
                .last()
                .and_then(|n| extract_type_node(src, n));
            ty.map_or(ExprType::Unknown, ExprType::Typed)
        }
        b"new_expression" => node
            .field(b"constructor")
            .and_then(|c| constructor_name(src, c))
            .map_or(ExprType::Unknown, ExprType::Typed),
        b"call_expression" => {
            let Some(func) = node.field(b"function") else {
                return ExprType::Unknown;
            };
            if func.ty() != b"identifier" {
                return ExprType::Unknown;
            }
            let fname = text(src, func);
            if fname == "inject" {
                if let Some(args) = node.field(b"arguments") {
                    if let Some(first) = args.children().into_iter().next() {
                        if let Some(ty) = constructor_name(src, first) {
                            return ExprType::Typed(ty);
                        }
                    }
                }
                if let Some(type_args) = node.field(b"type_arguments") {
                    if let Some(first) = type_args.children().into_iter().next() {
                        if let Some(ty) = extract_type_node(src, first) {
                            return ExprType::Typed(ty);
                        }
                    }
                }
                return ExprType::Unknown;
            }
            if let Some(ret) = returns
                .and_then(|m| m.get(fname))
                .filter(|v| v.len() == 1)
                .and_then(|v| v.first())
                .filter(|ty| is_valid_type_name(ty))
            {
                return ExprType::Typed(ret.clone());
            }
            ExprType::Unknown
        }
        _ => ExprType::Unknown,
    }
}

fn has_keyword(src: &[u8], node: Node, kw: &[u8]) -> bool {
    let body_start = node.field(b"body").map_or(node.end(), |b| b.start());
    let name_start = node.field(b"name").map_or(body_start, |n| n.start());
    for child in node.all_children() {
        if child.start() >= name_start {
            break;
        }
        if child.ty() == kw || child.text(src) == kw {
            return true;
        }
    }
    false
}

fn is_param_property(src: &[u8], param: Node) -> bool {
    let pattern_start = param.field(b"pattern").map_or(param.end(), |p| p.start());
    for child in param.all_children() {
        if child.start() >= pattern_start {
            break;
        }
        if matches!(
            child.ty(),
            b"accessibility_modifier" | b"override_modifier" | b"readonly"
        ) || matches!(
            child.text(src),
            b"public" | b"private" | b"protected" | b"readonly" | b"override"
        ) {
            return true;
        }
    }
    false
}

fn collect_params(
    src: &[u8],
    params_node: Option<Node>,
    returns: Option<&HashMap<&str, Vec<String>>>,
    is_ctor: bool,
    props: &mut ClassProps,
) -> HashMap<String, String> {
    let mut locals = HashMap::new();
    let Some(params_node) = params_node else {
        return locals;
    };
    for param in params_node.children() {
        if !matches!(param.ty(), b"required_parameter" | b"optional_parameter") {
            continue;
        }
        let Some(pat) = param.field(b"pattern") else {
            continue;
        };
        if pat.ty() != b"identifier" {
            continue;
        }
        let name = text(src, pat);
        if name.is_empty() || name == "this" {
            continue;
        }
        let type_node = param.field(b"type").or_else(|| {
            param
                .children()
                .into_iter()
                .find(|n| n.ty() == b"type_annotation")
        });
        let declared_ty = type_node.and_then(|n| extract_type_node(src, n));
        let init_ty = param
            .field(b"value")
            .map(|v| expr_type(src, v, &locals, returns));

        if let Some(ty) = &declared_ty {
            locals.insert(name.to_owned(), ty.clone());
        } else if let Some(ExprType::Typed(ty)) = &init_ty {
            locals.insert(name.to_owned(), ty.clone());
        }

        if is_ctor && is_param_property(src, param) {
            if type_node.is_some() {
                props.record_declared(name.to_owned(), declared_ty);
            } else if let Some(init) = init_ty {
                props.record_inferred(name.to_owned(), init);
            } else {
                props.record_declared(name.to_owned(), None);
            }
        }
    }
    locals
}

fn scan_this_assignments(
    src: &[u8],
    body: Node,
    mut locals: HashMap<String, String>,
    returns: Option<&HashMap<&str, Vec<String>>>,
    props: &mut ClassProps,
) {
    let mut stack = vec![(body, 0u32)];
    while let Some((node, depth)) = stack.pop() {
        if depth >= super::LIMIT {
            continue;
        }
        match node.ty() {
            // Nested non-arrow functions and nested classes rebind `this`.
            b"function_declaration"
            | b"function_expression"
            | b"generator_function"
            | b"generator_function_declaration"
            | b"class"
            | b"class_declaration"
            | b"abstract_class_declaration" => continue,
            b"variable_declarator" => {
                if let Some(id) = node.field(b"name").filter(|n| n.ty() == b"identifier") {
                    let name = text(src, id);
                    let declared = node
                        .field(b"type")
                        .or_else(|| {
                            node.children()
                                .into_iter()
                                .find(|n| n.ty() == b"type_annotation")
                        })
                        .and_then(|n| extract_type_node(src, n));
                    if let Some(ty) = declared {
                        locals.insert(name.to_owned(), ty);
                    } else if let Some(val) = node.field(b"value") {
                        if let ExprType::Typed(ty) = expr_type(src, val, &locals, returns) {
                            locals.insert(name.to_owned(), ty);
                        }
                    }
                }
            }
            b"assignment_expression" => {
                if let (Some(left), Some(right)) = (node.field(b"left"), node.field(b"right")) {
                    if left.ty() == b"member_expression"
                        && left.field(b"object").is_some_and(|o| o.ty() == b"this")
                    {
                        if let Some(prop) = left
                            .field(b"property")
                            .filter(|p| p.ty() == b"property_identifier")
                        {
                            let prop_name = text(src, prop).to_owned();
                            let ty = expr_type(src, right, &locals, returns);
                            props.record_inferred(prop_name, ty);
                        }
                    }
                }
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().rev().map(|c| (c, depth + 1)));
    }
}

fn scan_getter_returns(
    src: &[u8],
    body: Node,
    locals: &HashMap<String, String>,
    returns: Option<&HashMap<&str, Vec<String>>>,
    getter_name: &str,
    props: &mut ClassProps,
) {
    let mut found: Option<String> = None;
    let mut alias: Option<String> = None;
    let mut unknown = false;
    let mut stack = vec![(body, 0u32)];
    while let Some((node, depth)) = stack.pop() {
        if depth >= super::LIMIT {
            continue;
        }
        match node.ty() {
            b"function_declaration"
            | b"function_expression"
            | b"arrow_function"
            | b"generator_function"
            | b"generator_function_declaration"
            | b"class"
            | b"class_declaration"
            | b"abstract_class_declaration" => continue,
            b"return_statement" => {
                let Some(arg) = node.children().into_iter().next() else {
                    continue;
                };
                if arg.ty() == b"member_expression"
                    && arg.field(b"object").is_some_and(|o| o.ty() == b"this")
                {
                    if let Some(prop) = arg
                        .field(b"property")
                        .filter(|p| p.ty() == b"property_identifier")
                    {
                        let target = text(src, prop);
                        match &alias {
                            None => alias = Some(target.to_owned()),
                            Some(prev) if prev == target => {}
                            Some(_) => unknown = true,
                        }
                        continue;
                    }
                }
                match expr_type(src, arg, locals, returns) {
                    ExprType::Nullish => {}
                    ExprType::Typed(ty) => match &found {
                        None => found = Some(ty),
                        Some(prev) if prev == &ty => {}
                        Some(_) => unknown = true,
                    },
                    ExprType::Unknown => unknown = true,
                }
                continue;
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().rev().map(|c| (c, depth + 1)));
    }
    if unknown {
        props.record_inferred(getter_name.to_owned(), ExprType::Unknown);
    } else if let Some(ty) = found {
        if alias.is_some() {
            props.record_inferred(getter_name.to_owned(), ExprType::Unknown);
        } else {
            props.record_inferred(getter_name.to_owned(), ExprType::Typed(ty));
        }
    } else if let Some(target) = alias {
        props.record_inferred(getter_name.to_owned(), ExprType::Unknown);
        props.getter_aliases.push((getter_name.to_owned(), target));
    }
}

fn extract_class(
    src: &[u8],
    body: Node,
    returns: Option<&HashMap<&str, Vec<String>>>,
) -> HashMap<String, Option<String>> {
    let mut props = ClassProps::default();
    let empty = HashMap::new();
    for member in body.children() {
        match member.ty() {
            b"public_field_definition" | b"field_definition" => {
                if has_keyword(src, member, b"static") {
                    continue;
                }
                let value = member.field(b"value");
                if let Some(val) = value {
                    if val.ty() == b"arrow_function" {
                        if let Some(fn_body) = val.field(b"body") {
                            let locals = collect_params(
                                src,
                                val.field(b"parameters"),
                                returns,
                                false,
                                &mut props,
                            );
                            scan_this_assignments(src, fn_body, locals, returns, &mut props);
                        }
                        continue;
                    }
                    if matches!(val.ty(), b"function_expression" | b"generator_function") {
                        continue;
                    }
                }
                let Some(name_node) = member
                    .field(b"name")
                    .or_else(|| member.field(b"property"))
                    .filter(|n| n.ty() == b"property_identifier")
                else {
                    continue;
                };
                let name = text(src, name_node);
                if name.is_empty() {
                    continue;
                }
                let type_node = member.field(b"type").or_else(|| {
                    member
                        .children()
                        .into_iter()
                        .find(|n| n.ty() == b"type_annotation")
                });
                if let Some(t) = type_node {
                    props.record_declared(name.to_owned(), extract_type_node(src, t));
                } else if let Some(val) = value {
                    let ty = expr_type(src, val, &empty, returns);
                    props.record_inferred(name.to_owned(), ty);
                } else {
                    props.record_uninitialized(name.to_owned());
                }
            }
            b"method_definition" => {
                if has_keyword(src, member, b"static") {
                    continue;
                }
                let is_getter = has_keyword(src, member, b"get");
                let is_setter = !is_getter && has_keyword(src, member, b"set");
                let name_node = member.field(b"name");
                let name = name_node.map_or("", |n| text(src, n));
                let is_ctor = !is_getter && !is_setter && name == "constructor";
                let locals = collect_params(
                    src,
                    member.field(b"parameters"),
                    returns,
                    is_ctor,
                    &mut props,
                );
                if is_getter {
                    if name_node.is_some_and(|n| n.ty() == b"property_identifier")
                        && !name.is_empty()
                    {
                        let ret_type = member.field(b"return_type").or_else(|| {
                            member
                                .children()
                                .into_iter()
                                .find(|n| n.ty() == b"type_annotation")
                        });
                        if let Some(t) = ret_type {
                            props.record_declared(name.to_owned(), extract_type_node(src, t));
                        } else if let Some(fn_body) = member.field(b"body") {
                            scan_getter_returns(src, fn_body, &locals, returns, name, &mut props);
                        }
                    }
                    continue;
                }
                if let Some(fn_body) = member.field(b"body") {
                    scan_this_assignments(src, fn_body, locals, returns, &mut props);
                }
            }
            _ => {}
        }
    }
    props.finish()
}

/// Extract per-class instance properties for a JavaScript/TypeScript file,
/// keyed by the class node's `source_start_byte`.
pub(crate) fn extract(
    file: &File,
    returns: Option<&HashMap<&str, Vec<String>>>,
    budget: Option<&(u64, String)>,
) -> HashMap<usize, HashMap<String, Option<String>>> {
    let mut out = HashMap::new();
    if !file.symbols.iter().any(|s| s.kind == "class") {
        return out;
    }
    let Some(tree) = super::js_scopes::Scan::parse_tree(file, budget.map(|(m, _)| *m)) else {
        return out;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let src = &file.content;
    let mut stack = vec![(root, 0u32)];
    while let Some((node, depth)) = stack.pop() {
        if depth >= super::LIMIT {
            continue;
        }
        if matches!(
            node.ty(),
            b"class" | b"class_declaration" | b"abstract_class_declaration"
        ) {
            if let Some(body) = node.field(b"body") {
                let props = extract_class(src, body, returns);
                if !props.is_empty() {
                    out.insert(node.start(), props);
                }
            }
        }
        stack.extend(node.children().into_iter().rev().map(|c| (c, depth + 1)));
    }
    out
}
