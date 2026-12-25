//! Extract per-class JavaScript and TypeScript instance property types and
//! block-scoped local/parameter bindings from the syntax tree.
use super::{ts_tree_root_node, File, Node};
use std::collections::HashMap;

enum ExprType {
    Typed(String),
    Nullish,
    Unknown,
}

#[derive(Clone, Debug)]
pub(crate) enum BindingKind {
    Value(Option<String>),
    ThisProperty { class_start: usize, prop: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BindingSource {
    Parameter,
    Local,
    Property,
}

#[derive(Clone, Debug)]
pub(crate) struct LocalBinding {
    pub range: std::ops::Range<usize>,
    pub kind: BindingKind,
    pub source: BindingSource,
}

#[derive(Default)]
pub(crate) struct LocalBindings {
    entries: HashMap<String, Vec<LocalBinding>>,
}

impl LocalBindings {
    /// Return the innermost lexical binding for `name` covering file byte `at`.
    pub(crate) fn at(&self, name: &str, at: usize) -> Option<&LocalBinding> {
        self.entries
            .get(name)?
            .iter()
            .filter(|b| b.range.contains(&at))
            .min_by_key(|b| {
                (
                    b.range.end.saturating_sub(b.range.start),
                    std::cmp::Reverse(b.range.start),
                )
            })
    }

    /// True if `name` has any binding inside `scope` whose kind is untyped/unknown
    /// or destructured from `this`.
    pub(crate) fn has_special_in(&self, name: &str, scope: &std::ops::Range<usize>) -> bool {
        self.entries.get(name).is_some_and(|list| {
            list.iter().any(|b| {
                b.range.start < scope.end
                    && b.range.end > scope.start
                    && matches!(
                        b.kind,
                        BindingKind::Value(None) | BindingKind::ThisProperty { .. }
                    )
            })
        })
    }

    /// True if `name` has any lexical binding overlapping `scope`.
    pub(crate) fn has_any_in(&self, name: &str, scope: &std::ops::Range<usize>) -> bool {
        self.entries.get(name).is_some_and(|list| {
            list.iter()
                .any(|b| b.range.start < scope.end && b.range.end > scope.start)
        })
    }

    fn push(&mut self, name: &str, binding: LocalBinding) {
        if !name.is_empty() && name != "this" {
            self.entries
                .entry(name.to_owned())
                .or_default()
                .push(binding);
        }
    }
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
    // Conflict tracker for inferred types (two distinct non-nullish types or
    // an explicit unknown assignment).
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
        b"union_type" => {
            let mut names = Vec::new();
            for child in node.children() {
                if let Some(name) = extract_type_node(src, child) {
                    if !names.iter().any(|seen| seen == &name) {
                        names.push(name);
                    }
                }
            }
            match names.len() {
                0 => None,
                1 => names.pop(),
                _ => Some(names.join("|")),
            }
        }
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

fn collect_pattern_names<'a>(src: &'a [u8], node: Node, out: &mut Vec<&'a str>) {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"identifier" | b"shorthand_property_identifier_pattern" => {
                let name = text(src, n);
                if !name.is_empty() {
                    out.push(name);
                }
            }
            b"pair_pattern" => {
                if let Some(val) = n.field(b"value") {
                    stack.push(val);
                }
            }
            b"assignment_pattern" => {
                if let Some(left) = n.field(b"left") {
                    stack.push(left);
                }
            }
            b"object_assignment_pattern" => {
                if let Some(left) = n.field(b"left") {
                    stack.push(left);
                }
            }
            b"rest_pattern" | b"array_pattern" | b"object_pattern" => {
                stack.extend(n.children().into_iter().rev());
            }
            b"required_parameter" | b"optional_parameter" => {
                if let Some(pat) = n.field(b"pattern") {
                    stack.push(pat);
                }
            }
            _ => {}
        }
    }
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

fn apply_arrow_params_to_locals(
    src: &[u8],
    arrow: Node,
    locals: &mut HashMap<String, String>,
    returns: Option<&HashMap<&str, Vec<String>>>,
) {
    if let Some(param) = arrow.field(b"parameter") {
        let mut names = Vec::new();
        collect_pattern_names(src, param, &mut names);
        for name in names {
            locals.remove(name);
        }
        return;
    }
    let Some(params) = arrow.field(b"parameters") else {
        return;
    };
    for param in params.children() {
        match param.ty() {
            b"required_parameter" | b"optional_parameter" => {
                let Some(pat) = param.field(b"pattern") else {
                    continue;
                };
                if pat.ty() == b"identifier" {
                    let name = text(src, pat);
                    let type_node = param.field(b"type").or_else(|| {
                        param
                            .children()
                            .into_iter()
                            .find(|n| n.ty() == b"type_annotation")
                    });
                    if let Some(t) = type_node {
                        if let Some(ty) = extract_type_node(src, t) {
                            locals.insert(name.to_owned(), ty);
                        } else {
                            locals.remove(name);
                        }
                    } else if let Some(val) = param.field(b"value") {
                        if let ExprType::Typed(ty) = expr_type(src, val, locals, returns) {
                            locals.insert(name.to_owned(), ty);
                        } else {
                            locals.remove(name);
                        }
                    } else {
                        locals.remove(name);
                    }
                } else {
                    let mut names = Vec::new();
                    collect_pattern_names(src, pat, &mut names);
                    for name in names {
                        locals.remove(name);
                    }
                }
            }
            b"identifier" => {
                locals.remove(text(src, param));
            }
            _ => {
                let mut names = Vec::new();
                collect_pattern_names(src, param, &mut names);
                for name in names {
                    locals.remove(name);
                }
            }
        }
    }
}

fn scan_this_assignments(
    src: &[u8],
    node: Node,
    depth: u32,
    locals: &mut HashMap<String, String>,
    returns: Option<&HashMap<&str, Vec<String>>>,
    props: &mut ClassProps,
) {
    if depth >= super::LIMIT {
        return;
    }
    match node.ty() {
        // Nested non-arrow functions and nested classes rebind `this`.
        b"function_declaration"
        | b"function_expression"
        | b"generator_function"
        | b"generator_function_declaration"
        | b"class"
        | b"class_declaration"
        | b"abstract_class_declaration" => return,
        b"statement_block" | b"for_statement" | b"for_in_statement" => {
            let mut inner = locals.clone();
            for child in node.children() {
                scan_this_assignments(src, child, depth + 1, &mut inner, returns, props);
            }
            return;
        }
        b"catch_clause" => {
            let mut inner = locals.clone();
            if let Some(param) = node.field(b"parameter") {
                let mut names = Vec::new();
                collect_pattern_names(src, param, &mut names);
                for name in names {
                    inner.remove(name);
                }
            }
            for child in node.children() {
                scan_this_assignments(src, child, depth + 1, &mut inner, returns, props);
            }
            return;
        }
        b"arrow_function" => {
            let mut inner = locals.clone();
            apply_arrow_params_to_locals(src, node, &mut inner, returns);
            if let Some(body) = node.field(b"body") {
                scan_this_assignments(src, body, depth + 1, &mut inner, returns, props);
            }
            return;
        }
        b"variable_declarator" => {
            if let Some(val) = node.field(b"value") {
                scan_this_assignments(src, val, depth + 1, locals, returns, props);
            }
            if let Some(pat) = node.field(b"name") {
                if pat.ty() == b"identifier" {
                    let name = text(src, pat);
                    let type_node = node.field(b"type").or_else(|| {
                        node.children()
                            .into_iter()
                            .find(|n| n.ty() == b"type_annotation")
                    });
                    if let Some(t) = type_node {
                        if let Some(ty) = extract_type_node(src, t) {
                            locals.insert(name.to_owned(), ty);
                        } else {
                            locals.remove(name);
                        }
                    } else if let Some(val) = node.field(b"value") {
                        if let ExprType::Typed(ty) = expr_type(src, val, locals, returns) {
                            locals.insert(name.to_owned(), ty);
                        } else {
                            locals.remove(name);
                        }
                    } else {
                        locals.remove(name);
                    }
                } else {
                    let mut names = Vec::new();
                    collect_pattern_names(src, pat, &mut names);
                    for name in names {
                        locals.remove(name);
                    }
                }
            }
            return;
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
                        let ty = expr_type(src, right, locals, returns);
                        props.record_inferred(prop_name, ty);
                    }
                } else if left.ty() == b"identifier" {
                    let name = text(src, left);
                    if let ExprType::Typed(ty) = expr_type(src, right, locals, returns) {
                        locals.insert(name.to_owned(), ty);
                    } else {
                        locals.remove(name);
                    }
                }
            }
        }
        _ => {}
    }
    for child in node.children() {
        scan_this_assignments(src, child, depth + 1, locals, returns, props);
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
        props.record_uninitialized(getter_name.to_owned());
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
                            let mut locals = collect_params(
                                src,
                                val.field(b"parameters"),
                                returns,
                                false,
                                &mut props,
                            );
                            scan_this_assignments(
                                src,
                                fn_body,
                                0,
                                &mut locals,
                                returns,
                                &mut props,
                            );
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
                let mut locals = collect_params(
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
                    scan_this_assignments(src, fn_body, 0, &mut locals, returns, &mut props);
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

fn is_loader_expr(src: &[u8], mut node: Node) -> bool {
    if node.ty() == b"await_expression" {
        if let Some(inner) = node.children().into_iter().next() {
            node = inner;
        }
    }
    if node.ty() != b"call_expression" {
        return false;
    }
    node.field(b"function").is_some_and(|f| {
        f.ty() == b"import" || (f.ty() == b"identifier" && text(src, f) == "require")
    })
}

fn is_dynamic_import_then_callback(
    src: &[u8],
    parent: Option<Node>,
    grandparent: Option<Node>,
) -> bool {
    let Some(args) = parent.filter(|n| n.ty() == b"arguments") else {
        return false;
    };
    let Some(call) = grandparent.filter(|n| n.ty() == b"call_expression") else {
        return false;
    };
    let Some(func) = call
        .field(b"function")
        .filter(|f| f.ty() == b"member_expression")
    else {
        return false;
    };
    if !func
        .field(b"property")
        .is_some_and(|p| text(src, p) == "then")
    {
        return false;
    }
    let Some(obj) = func.field(b"object") else {
        return false;
    };
    let _ = args;
    obj.field(b"function")
        .is_some_and(|f| f.ty() == b"import" || text(src, f) == "import")
        || obj
            .text(src)
            .trim_ascii_start()
            .strip_prefix(b"import")
            .is_some_and(|rest| rest.trim_ascii_start().starts_with(b"("))
}

#[derive(Clone)]
struct BindCtx {
    block: std::ops::Range<usize>,
    function: std::ops::Range<usize>,
    in_inner: bool,
    this_class: Option<usize>,
}

fn record_callable_params(
    src: &[u8],
    callable: Node,
    body_range: std::ops::Range<usize>,
    returns: Option<&HashMap<&str, Vec<String>>>,
    skip_first: bool,
    out: &mut LocalBindings,
) {
    let empty = HashMap::new();
    if let Some(param) = callable.field(b"parameter") {
        if skip_first {
            return;
        }
        let mut names = Vec::new();
        collect_pattern_names(src, param, &mut names);
        for name in names {
            out.push(
                name,
                LocalBinding {
                    range: body_range.clone(),
                    kind: BindingKind::Value(None),
                    source: BindingSource::Parameter,
                },
            );
        }
        return;
    }
    let Some(params) = callable.field(b"parameters") else {
        return;
    };
    for (idx, param) in params.children().into_iter().enumerate() {
        if skip_first && idx == 0 {
            continue;
        }
        match param.ty() {
            b"required_parameter" | b"optional_parameter" => {
                let Some(pat) = param.field(b"pattern") else {
                    continue;
                };
                if pat.ty() == b"identifier" {
                    let name = text(src, pat);
                    let type_node = param.field(b"type").or_else(|| {
                        param
                            .children()
                            .into_iter()
                            .find(|n| n.ty() == b"type_annotation")
                    });
                    let ty = if let Some(t) = type_node {
                        extract_type_node(src, t)
                    } else if let Some(val) = param.field(b"value") {
                        match expr_type(src, val, &empty, returns) {
                            ExprType::Typed(t) => Some(t),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    out.push(
                        name,
                        LocalBinding {
                            range: body_range.clone(),
                            kind: BindingKind::Value(ty),
                            source: BindingSource::Parameter,
                        },
                    );
                } else {
                    let mut names = Vec::new();
                    collect_pattern_names(src, pat, &mut names);
                    for name in names {
                        out.push(
                            name,
                            LocalBinding {
                                range: body_range.clone(),
                                kind: BindingKind::Value(None),
                                source: BindingSource::Parameter,
                            },
                        );
                    }
                }
            }
            b"identifier" => {
                out.push(
                    text(src, param),
                    LocalBinding {
                        range: body_range.clone(),
                        kind: BindingKind::Value(None),
                        source: BindingSource::Parameter,
                    },
                );
            }
            b"assignment_pattern" => {
                if let Some(left) = param.field(b"left") {
                    if left.ty() == b"identifier" {
                        let ty = param.field(b"right").and_then(|val| {
                            match expr_type(src, val, &empty, returns) {
                                ExprType::Typed(t) => Some(t),
                                _ => None,
                            }
                        });
                        out.push(
                            text(src, left),
                            LocalBinding {
                                range: body_range.clone(),
                                kind: BindingKind::Value(ty),
                                source: BindingSource::Parameter,
                            },
                        );
                    } else {
                        let mut names = Vec::new();
                        collect_pattern_names(src, left, &mut names);
                        for name in names {
                            out.push(
                                name,
                                LocalBinding {
                                    range: body_range.clone(),
                                    kind: BindingKind::Value(None),
                                    source: BindingSource::Parameter,
                                },
                            );
                        }
                    }
                }
            }
            _ => {
                let mut names = Vec::new();
                collect_pattern_names(src, param, &mut names);
                for name in names {
                    out.push(
                        name,
                        LocalBinding {
                            range: body_range.clone(),
                            kind: BindingKind::Value(None),
                            source: BindingSource::Parameter,
                        },
                    );
                }
            }
        }
    }
}

fn walk_bindings(
    src: &[u8],
    node: Node,
    parent: Option<Node>,
    grandparent: Option<Node>,
    depth: u32,
    ctx: &BindCtx,
    returns: Option<&HashMap<&str, Vec<String>>>,
    out: &mut LocalBindings,
) {
    if depth >= super::LIMIT {
        return;
    }
    let empty = HashMap::new();
    let mut next_ctx = ctx.clone();

    match node.ty() {
        b"class" | b"class_declaration" | b"abstract_class_declaration" => {
            if ctx.in_inner {
                if let Some(name) = node.field(b"name") {
                    out.push(
                        text(src, name),
                        LocalBinding {
                            range: ctx.block.clone(),
                            kind: BindingKind::Value(None),
                            source: BindingSource::Local,
                        },
                    );
                }
            }
            next_ctx.this_class = Some(node.start());
            next_ctx.block = node.start()..node.end();
        }
        b"method_definition" => {
            let static_method = has_keyword(src, node, b"static");
            let body_range = node.start()..node.end();
            record_callable_params(src, node, body_range.clone(), returns, false, out);
            next_ctx.block = body_range.clone();
            next_ctx.function = body_range;
            next_ctx.in_inner = true;
            if static_method {
                next_ctx.this_class = None;
            }
        }
        b"function_declaration" | b"generator_function_declaration" => {
            if ctx.in_inner {
                if let Some(name) = node.field(b"name") {
                    out.push(
                        text(src, name),
                        LocalBinding {
                            range: ctx.block.clone(),
                            kind: BindingKind::Value(None),
                            source: BindingSource::Local,
                        },
                    );
                }
            }
            let body_range = node.start()..node.end();
            record_callable_params(src, node, body_range.clone(), returns, false, out);
            next_ctx.block = body_range.clone();
            next_ctx.function = body_range;
            next_ctx.in_inner = true;
            next_ctx.this_class = None;
        }
        b"function_expression" | b"generator_function" => {
            let body_range = node.start()..node.end();
            let skip_first = is_dynamic_import_then_callback(src, parent, grandparent);
            record_callable_params(src, node, body_range.clone(), returns, skip_first, out);
            next_ctx.block = body_range.clone();
            next_ctx.function = body_range;
            next_ctx.in_inner = true;
            next_ctx.this_class = None;
        }
        b"arrow_function" => {
            let body_range = node.start()..node.end();
            let skip_first = is_dynamic_import_then_callback(src, parent, grandparent);
            record_callable_params(src, node, body_range.clone(), returns, skip_first, out);
            next_ctx.block = body_range.clone();
            next_ctx.function = body_range;
            next_ctx.in_inner = true;
            // Arrow functions inherit `this_class` from enclosing class/method.
        }
        b"statement_block" => {
            // Only create a new lexical block when not the direct body of a callable
            // (which already set block to its own range).
            if !parent.is_some_and(|p| {
                matches!(
                    p.ty(),
                    b"method_definition"
                        | b"function_declaration"
                        | b"generator_function_declaration"
                        | b"function_expression"
                        | b"generator_function"
                        | b"arrow_function"
                        | b"catch_clause"
                )
            }) {
                next_ctx.block = node.start()..node.end();
                next_ctx.in_inner = true;
            }
        }
        b"for_statement" | b"for_in_statement" => {
            next_ctx.block = node.start()..node.end();
            next_ctx.in_inner = true;
        }
        b"catch_clause" => {
            let range = node.start()..node.end();
            if let Some(param) = node.field(b"parameter") {
                let mut names = Vec::new();
                collect_pattern_names(src, param, &mut names);
                for name in names {
                    out.push(
                        name,
                        LocalBinding {
                            range: range.clone(),
                            kind: BindingKind::Value(None),
                            source: BindingSource::Local,
                        },
                    );
                }
            }
            next_ctx.block = range;
            next_ctx.in_inner = true;
        }
        b"lexical_declaration" | b"variable_declaration" => {
            if ctx.in_inner {
                let is_var = node.ty() == b"variable_declaration";
                let scope = if is_var {
                    ctx.function.clone()
                } else {
                    ctx.block.clone()
                };
                for child in node.children() {
                    if child.ty() != b"variable_declarator" {
                        continue;
                    }
                    let Some(pat) = child.field(b"name") else {
                        continue;
                    };
                    let val = child.field(b"value");
                    if val.is_some_and(|v| is_loader_expr(src, v)) {
                        continue;
                    }
                    if pat.ty() == b"identifier" {
                        let name = text(src, pat);
                        let type_node = child.field(b"type").or_else(|| {
                            child
                                .children()
                                .into_iter()
                                .find(|n| n.ty() == b"type_annotation")
                        });
                        let ty = if let Some(t) = type_node {
                            extract_type_node(src, t)
                        } else if let Some(v) = val {
                            match expr_type(src, v, &empty, returns) {
                                ExprType::Typed(t) => Some(t),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        out.push(
                            name,
                            LocalBinding {
                                range: scope.clone(),
                                kind: BindingKind::Value(ty),
                                source: BindingSource::Local,
                            },
                        );
                    } else if pat.ty() == b"object_pattern"
                        && val.is_some_and(|v| v.ty() == b"this")
                        && ctx.this_class.is_some()
                    {
                        let class_start = ctx.this_class.unwrap();
                        for item in pat.children() {
                            match item.ty() {
                                b"shorthand_property_identifier_pattern" => {
                                    let prop = text(src, item);
                                    out.push(
                                        prop,
                                        LocalBinding {
                                            range: scope.clone(),
                                            kind: BindingKind::ThisProperty {
                                                class_start,
                                                prop: prop.to_owned(),
                                            },
                                            source: BindingSource::Property,
                                        },
                                    );
                                }
                                b"object_assignment_pattern" => {
                                    if let Some(left) = item.field(b"left").filter(|l| {
                                        l.ty() == b"shorthand_property_identifier_pattern"
                                    }) {
                                        let prop = text(src, left);
                                        out.push(
                                            prop,
                                            LocalBinding {
                                                range: scope.clone(),
                                                kind: BindingKind::ThisProperty {
                                                    class_start,
                                                    prop: prop.to_owned(),
                                                },
                                                source: BindingSource::Property,
                                            },
                                        );
                                    }
                                }
                                b"pair_pattern" => {
                                    let key = item.field(b"key").map(|k| text(src, k));
                                    let value = item.field(b"value");
                                    if let (Some(prop), Some(v)) = (key, value) {
                                        let target = if v.ty() == b"assignment_pattern" {
                                            v.field(b"left")
                                        } else {
                                            Some(v)
                                        };
                                        if let Some(id) = target.filter(|t| t.ty() == b"identifier")
                                        {
                                            out.push(
                                                text(src, id),
                                                LocalBinding {
                                                    range: scope.clone(),
                                                    kind: BindingKind::ThisProperty {
                                                        class_start,
                                                        prop: prop.to_owned(),
                                                    },
                                                    source: BindingSource::Property,
                                                },
                                            );
                                        } else {
                                            let mut names = Vec::new();
                                            collect_pattern_names(src, v, &mut names);
                                            for name in names {
                                                out.push(
                                                    name,
                                                    LocalBinding {
                                                        range: scope.clone(),
                                                        kind: BindingKind::Value(None),
                                                        source: BindingSource::Local,
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                                _ => {
                                    let mut names = Vec::new();
                                    collect_pattern_names(src, item, &mut names);
                                    for name in names {
                                        out.push(
                                            name,
                                            LocalBinding {
                                                range: scope.clone(),
                                                kind: BindingKind::Value(None),
                                                source: BindingSource::Local,
                                            },
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        let mut names = Vec::new();
                        collect_pattern_names(src, pat, &mut names);
                        for name in names {
                            out.push(
                                name,
                                LocalBinding {
                                    range: scope.clone(),
                                    kind: BindingKind::Value(None),
                                    source: BindingSource::Local,
                                },
                            );
                        }
                    }
                }
            }
        }
        _ => {}
    }

    for child in node.children() {
        walk_bindings(
            src,
            child,
            Some(node),
            parent,
            depth + 1,
            &next_ctx,
            returns,
            out,
        );
    }
}

/// Extract block-scoped local, parameter, catch, arrow, and `this`-destructured
/// bindings across a JS/TS file from its syntax tree.
pub(crate) fn extract_bindings(
    file: &File,
    returns: Option<&HashMap<&str, Vec<String>>>,
    budget: Option<&(u64, String)>,
) -> Option<LocalBindings> {
    let tree = super::js_scopes::Scan::parse_tree(file, budget.map(|(m, _)| *m))?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let program = root.start()..root.end();
    let ctx = BindCtx {
        block: program.clone(),
        function: program,
        in_inner: false,
        this_class: None,
    };
    let mut out = LocalBindings::default();
    walk_bindings(&file.content, root, None, None, 0, &ctx, returns, &mut out);
    Some(out)
}
