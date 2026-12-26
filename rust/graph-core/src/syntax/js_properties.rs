//! Extract per-class JavaScript and TypeScript instance property types and
//! block-scoped local/parameter bindings from the syntax tree.
use super::{ts_tree_root_node, File, Node};
use std::collections::HashMap;

#[cfg(test)]
thread_local! {
    pub(crate) static JS_BINDING_PARSE_COUNT: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

enum ExprType {
    Typed(String),
    Nullish,
    Unknown,
}

#[derive(Clone, Debug)]
pub(crate) enum BindingKind {
    Value(Option<String>),
    ThisProperty {
        class_start: usize,
        prop: String,
    },
    /// `const that = this` (or `const that: this = this`) inside a class method.
    ThisReceiver {
        class_start: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BindingSource {
    Parameter,
    Local,
    Property,
    /// Type inferred from a factory call such as `const widget = makeWidget()`.
    Factory,
}

#[derive(Clone, Debug)]
pub(crate) struct LocalBinding {
    pub range: std::ops::Range<usize>,
    pub kind: BindingKind,
    pub source: BindingSource,
    /// True when the type came from a TypeScript annotation or a class name.
    pub declared: bool,
}

/// Typed JS/TS locals, parameters, local classes, and `this` aliases from the
/// syntax tree. Owned by `js_scopes::Scan` so receiver lookup has one JS/TS
/// scope path; Scan still answers namespace, CommonJS, and require visibility.
#[derive(Default)]
pub(crate) struct LocalBindings {
    entries: HashMap<String, Vec<LocalBinding>>,
    nested: Vec<std::ops::Range<usize>>,
    tdz: Vec<(String, std::ops::Range<usize>, usize)>,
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

    /// True if `name` has any lexical binding overlapping `scope`.
    pub(crate) fn has_any_in(&self, name: &str, scope: &std::ops::Range<usize>) -> bool {
        self.entries.get(name).is_some_and(|list| {
            list.iter()
                .any(|b| b.range.start < scope.end && b.range.end > scope.start)
        })
    }

    /// Record a lexical binding, keeping the pre-initialization span untyped so
    /// a call before `const api = new Local()` cannot use the later type.
    fn push_after_init(
        &mut self,
        name: &str,
        scope: std::ops::Range<usize>,
        decl_start: usize,
        initialized: usize,
        binding: LocalBinding,
    ) {
        let ready = initialized.max(scope.start).min(scope.end);
        if scope.start < ready {
            self.tdz
                .push((name.to_owned(), scope.start..ready, decl_start));
            self.push(
                name,
                LocalBinding {
                    range: scope.start..ready,
                    kind: BindingKind::Value(None),
                    source: binding.source,
                    declared: false,
                },
            );
        }
        if ready < scope.end {
            let mut visible = binding;
            visible.range = ready..scope.end;
            self.push(name, visible);
        }
    }

    /// Nested functions written before a declaration still close over the
    /// initialized binding. Direct calls in the pre-init span stay untyped.
    fn reveal_nested_tdz(&mut self) {
        let nested = self.nested.clone();
        let tdz = self.tdz.clone();
        for (name, hole, decl_start) in tdz {
            let Some(ready) = self.entries.get(&name).and_then(|list| {
                list.iter()
                    .find(|binding| binding.range.start == hole.end)
                    .cloned()
            }) else {
                continue;
            };
            for range in &nested {
                if range.start >= hole.start && range.end <= decl_start {
                    let mut visible = ready.clone();
                    visible.range = range.clone();
                    self.push(&name, visible);
                }
            }
        }
    }

    /// Type of the identifier a right-hand expression names, if that local is typed.
    fn rhs_typed_locals(
        &self,
        src: &[u8],
        value: Option<Node>,
        at: usize,
    ) -> HashMap<String, String> {
        let mut locals = HashMap::new();
        let Some(mut node) = value else {
            return locals;
        };
        for _ in 0..8 {
            match node.ty() {
                b"parenthesized_expression" | b"non_null_expression" => {
                    let Some(inner) = node.children().into_iter().next() else {
                        break;
                    };
                    node = inner;
                }
                b"await_expression" => {
                    let Some(inner) = node.field(b"argument").or_else(|| {
                        node.children()
                            .into_iter()
                            .find(|child| child.ty() != b"await")
                    }) else {
                        break;
                    };
                    node = inner;
                }
                _ => break,
            }
        }
        if node.ty() == b"identifier" {
            let name = text(src, node);
            if let Some(LocalBinding {
                kind: BindingKind::Value(Some(ty)),
                ..
            }) = self.at(name, at)
            {
                locals.insert(name.to_owned(), ty.clone());
            }
        }
        locals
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

fn annotated_type(node: Node) -> Option<Node> {
    node.field(b"type").or_else(|| {
        node.children()
            .into_iter()
            .find(|n| n.ty() == b"type_annotation")
    })
}

fn inferred_value_type(
    src: &[u8],
    type_node: Option<Node>,
    value: Option<Node>,
    locals: &HashMap<String, String>,
    returns: Option<&HashMap<&str, Vec<String>>>,
) -> Option<String> {
    if let Some(t) = type_node {
        extract_type_node(src, t)
    } else if let Some(v) = value {
        match expr_type(src, v, locals, returns) {
            ExprType::Typed(t) => Some(t),
            _ => None,
        }
    } else {
        None
    }
}

fn push_untyped_names(
    src: &[u8],
    node: Node,
    range: std::ops::Range<usize>,
    source: BindingSource,
    out: &mut LocalBindings,
) {
    let mut names = Vec::new();
    collect_pattern_names(src, node, &mut names);
    for name in names {
        out.push(
            name,
            LocalBinding {
                range: range.clone(),
                kind: BindingKind::Value(None),
                source,
                declared: false,
            },
        );
    }
}

fn report_parse_timeout(
    file: &File,
    budget: Option<&(u64, String)>,
    failures: &mut Vec<crate::model::Diagnostic>,
    effect: &str,
) {
    let duration = budget.map_or("5s", |(_, label)| label.as_str());
    let mut d = super::diagnostic(
        &file.path,
        "E_PARSE_TIMEOUT",
        format!("context deadline exceeded: tree-sitter scope parse exceeded {duration}"),
    );
    d.effect_on_semantic_completeness = effect.into();
    failures.push(d);
}

fn is_valid_type_name(ty: &str) -> bool {
    let last = ty.rsplit('.').next().unwrap_or(ty);
    !last.is_empty() && crate::unicode::capitalised(last)
}

fn extract_type_node(src: &[u8], node: Node) -> Option<String> {
    let mut names = Vec::new();
    let mut stack = vec![(node, 0u32)];
    while let Some((mut current, depth)) = stack.pop() {
        if depth >= super::LIMIT {
            continue;
        }
        loop {
            match current.ty() {
                b"type_annotation" | b"readonly_type" | b"parenthesized_type" => {
                    let Some(inner) = current.children().into_iter().next() else {
                        break;
                    };
                    current = inner;
                }
                _ => break,
            }
        }
        match current.ty() {
            b"type_identifier" | b"identifier" => {
                let name = text(src, current);
                if is_valid_type_name(name) && !names.iter().any(|seen| seen == name) {
                    names.push(name.to_owned());
                }
            }
            b"nested_type_identifier" => {
                let raw: String = text(src, current)
                    .split('.')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(".");
                if is_valid_type_name(&raw) && !names.iter().any(|seen| seen == &raw) {
                    names.push(raw);
                }
            }
            b"generic_type" => {
                if let Some(name) = current
                    .field(b"name")
                    .or_else(|| current.children().into_iter().next())
                {
                    stack.push((name, depth + 1));
                }
            }
            b"union_type" => {
                for child in current.children().into_iter().rev() {
                    stack.push((child, depth + 1));
                }
            }
            b"predefined_type" => {
                // `any`/`unknown` make the whole annotation unknown. Nullable
                // members such as `null` stay discarded so `Repo | null`
                // still names `Repo`.
                if matches!(text(src, current), "any" | "unknown") {
                    return None;
                }
            }
            _ => {}
        }
    }
    match names.len() {
        0 => None,
        1 => names.pop(),
        _ => Some(names.join("|")),
    }
}

fn is_this_expr(mut node: Node) -> bool {
    for _ in 0..8 {
        match node.ty() {
            b"parenthesized_expression" | b"non_null_expression" => {
                let Some(inner) = node.children().into_iter().next() else {
                    return false;
                };
                node = inner;
            }
            _ => break,
        }
    }
    node.ty() == b"this"
}

fn annotated_this(src: &[u8], mut node: Node) -> bool {
    for _ in 0..8 {
        match node.ty() {
            b"type_annotation" | b"readonly_type" | b"parenthesized_type" => {
                let Some(inner) = node.children().into_iter().next() else {
                    return false;
                };
                node = inner;
            }
            _ => break,
        }
    }
    matches!(node.ty(), b"this" | b"this_type") || text(src, node).trim() == "this"
}

fn factory_initializer(src: &[u8], mut node: Node) -> bool {
    for _ in 0..8 {
        match node.ty() {
            b"parenthesized_expression" | b"non_null_expression" => {
                let Some(inner) = node.children().into_iter().next() else {
                    return false;
                };
                node = inner;
            }
            b"await_expression" => {
                let Some(inner) = node.field(b"argument").or_else(|| {
                    node.children()
                        .into_iter()
                        .find(|child| child.ty() != b"await")
                }) else {
                    return false;
                };
                node = inner;
            }
            _ => break,
        }
    }
    if node.ty() != b"call_expression" {
        return false;
    }
    let Some(func) = node.field(b"function") else {
        return false;
    };
    func.ty() == b"identifier" && text(src, func) != "inject"
}

fn this_member_property(src: &[u8], mut node: Node) -> Option<String> {
    for _ in 0..8 {
        match node.ty() {
            b"parenthesized_expression" | b"non_null_expression" => {
                node = node.children().into_iter().next()?;
            }
            _ => break,
        }
    }
    if node.ty() != b"member_expression" {
        return None;
    }
    let object = node.field(b"object")?;
    if object.ty() != b"this" {
        return None;
    }
    let prop = node
        .field(b"property")
        .filter(|p| p.ty() == b"property_identifier")?;
    Some(text(src, prop).to_owned())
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
    let mut awaited = false;
    for _ in 0..8 {
        match node.ty() {
            b"parenthesized_expression" | b"non_null_expression" => {
                if let Some(inner) = node.children().into_iter().next() {
                    node = inner;
                } else {
                    break;
                }
            }
            b"await_expression" => {
                awaited = true;
                if let Some(inner) = node.field(b"argument").or_else(|| {
                    node.children()
                        .into_iter()
                        .find(|child| child.ty() != b"await")
                }) {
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
            if let Some(names) = returns.and_then(|m| m.get(fname)) {
                let picked = if awaited {
                    let rest: Vec<&String> = names
                        .iter()
                        .filter(|ty| ty.as_str() != "Promise" && is_valid_type_name(ty))
                        .collect();
                    (rest.len() == 1).then(|| rest[0].clone())
                } else {
                    (names.len() == 1 && is_valid_type_name(&names[0])).then(|| names[0].clone())
                };
                if let Some(ret) = picked {
                    return ExprType::Typed(ret);
                }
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
        let type_node = annotated_type(param);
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
                    if let Some(ty) = inferred_value_type(
                        src,
                        annotated_type(param),
                        param.field(b"value"),
                        locals,
                        returns,
                    ) {
                        locals.insert(name.to_owned(), ty);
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
    struct Frame {
        node: Node,
        depth: u32,
        locals: HashMap<String, String>,
        children: Vec<Node>,
        next: usize,
        started: bool,
        share_locals: bool,
        bind_after_children: bool,
    }
    let mut stack = vec![Frame {
        node,
        depth,
        locals: locals.clone(),
        children: Vec::new(),
        next: 0,
        started: false,
        share_locals: true,
        bind_after_children: false,
    }];
    while let Some(frame) = stack.last_mut() {
        if frame.depth >= super::LIMIT {
            let finished = stack.pop().unwrap();
            if finished.share_locals {
                if let Some(parent) = stack.last_mut() {
                    parent.locals = finished.locals;
                } else {
                    *locals = finished.locals;
                }
            }
            continue;
        }
        if !frame.started {
            frame.started = true;
            match frame.node.ty() {
                // Nested non-arrow functions, object methods, and nested
                // classes rebind `this`.
                b"function_declaration"
                | b"function_expression"
                | b"generator_function"
                | b"generator_function_declaration"
                | b"method_definition"
                | b"class"
                | b"class_declaration"
                | b"abstract_class_declaration" => {
                    stack.pop();
                    continue;
                }
                b"statement_block" | b"for_statement" | b"for_in_statement" => {
                    frame.share_locals = false;
                    frame.children = frame.node.children();
                }
                b"catch_clause" => {
                    frame.share_locals = false;
                    if let Some(param) = frame.node.field(b"parameter") {
                        let mut names = Vec::new();
                        collect_pattern_names(src, param, &mut names);
                        for name in names {
                            frame.locals.remove(name);
                        }
                    }
                    frame.children = frame.node.children();
                }
                b"arrow_function" => {
                    frame.share_locals = false;
                    apply_arrow_params_to_locals(src, frame.node, &mut frame.locals, returns);
                    frame.children = frame.node.field(b"body").into_iter().collect();
                }
                b"variable_declarator" => {
                    frame.bind_after_children = true;
                    frame.children = frame.node.field(b"value").into_iter().collect();
                }
                b"assignment_expression" => {
                    if let (Some(left), Some(right)) =
                        (frame.node.field(b"left"), frame.node.field(b"right"))
                    {
                        if left.ty() == b"member_expression"
                            && left.field(b"object").is_some_and(|o| o.ty() == b"this")
                        {
                            if let Some(prop) = left
                                .field(b"property")
                                .filter(|p| p.ty() == b"property_identifier")
                            {
                                let prop_name = text(src, prop).to_owned();
                                let ty = expr_type(src, right, &frame.locals, returns);
                                props.record_inferred(prop_name, ty);
                            }
                        } else if left.ty() == b"identifier" {
                            let name = text(src, left);
                            if let ExprType::Typed(ty) =
                                expr_type(src, right, &frame.locals, returns)
                            {
                                frame.locals.insert(name.to_owned(), ty);
                            } else {
                                frame.locals.remove(name);
                            }
                        }
                    }
                    frame.children = frame.node.children();
                }
                _ => {
                    frame.children = frame.node.children();
                }
            }
        }
        if frame.next < frame.children.len() {
            let child = frame.children[frame.next];
            frame.next += 1;
            let child_depth = frame.depth + 1;
            let child_locals = frame.locals.clone();
            stack.push(Frame {
                node: child,
                depth: child_depth,
                locals: child_locals,
                children: Vec::new(),
                next: 0,
                started: false,
                share_locals: true,
                bind_after_children: false,
            });
            continue;
        }
        if frame.bind_after_children {
            frame.bind_after_children = false;
            if let Some(pat) = frame.node.field(b"name") {
                if pat.ty() == b"identifier" {
                    let name = text(src, pat);
                    if let Some(ty) = inferred_value_type(
                        src,
                        annotated_type(frame.node),
                        frame.node.field(b"value"),
                        &frame.locals,
                        returns,
                    ) {
                        frame.locals.insert(name.to_owned(), ty);
                    } else {
                        frame.locals.remove(name);
                    }
                } else {
                    let mut names = Vec::new();
                    collect_pattern_names(src, pat, &mut names);
                    for name in names {
                        frame.locals.remove(name);
                    }
                }
            }
        }
        let finished = stack.pop().unwrap();
        if finished.share_locals {
            if let Some(parent) = stack.last_mut() {
                parent.locals = finished.locals;
            } else {
                *locals = finished.locals;
            }
        }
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

pub(crate) struct ClassExtract {
    pub instance: HashMap<String, Option<String>>,
    pub statics: HashMap<String, Option<String>>,
}

fn extract_class(
    src: &[u8],
    body: Node,
    returns: Option<&HashMap<&str, Vec<String>>>,
) -> ClassExtract {
    let mut instance = ClassProps::default();
    let mut statics = ClassProps::default();
    let empty = HashMap::new();
    for member in body.children() {
        let props = if has_keyword(src, member, b"static") {
            &mut statics
        } else {
            &mut instance
        };
        match member.ty() {
            b"public_field_definition" | b"field_definition" => {
                let value = member.field(b"value");
                if let Some(val) = value {
                    if val.ty() == b"arrow_function" {
                        if let Some(fn_body) = val.field(b"body") {
                            let mut locals = collect_params(
                                src,
                                val.field(b"parameters"),
                                returns,
                                false,
                                props,
                            );
                            scan_this_assignments(src, fn_body, 0, &mut locals, returns, props);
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
                if let Some(ty) =
                    inferred_value_type(src, annotated_type(member), value, &empty, returns)
                {
                    if annotated_type(member).is_some() {
                        props.record_declared(name.to_owned(), Some(ty));
                    } else {
                        props.record_inferred(name.to_owned(), ExprType::Typed(ty));
                    }
                } else if annotated_type(member).is_some() {
                    props.record_declared(name.to_owned(), None);
                } else if let Some(val) = value {
                    props.record_inferred(name.to_owned(), expr_type(src, val, &empty, returns));
                } else {
                    props.record_uninitialized(name.to_owned());
                }
            }
            b"method_definition" => {
                let is_getter = has_keyword(src, member, b"get");
                let is_setter = !is_getter && has_keyword(src, member, b"set");
                let name_node = member.field(b"name");
                let name = name_node.map_or("", |n| text(src, n));
                let is_ctor = !is_getter && !is_setter && name == "constructor";
                let mut locals =
                    collect_params(src, member.field(b"parameters"), returns, is_ctor, props);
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
                            scan_getter_returns(src, fn_body, &locals, returns, name, props);
                        }
                    }
                    continue;
                }
                if let Some(fn_body) = member.field(b"body") {
                    scan_this_assignments(src, fn_body, 0, &mut locals, returns, props);
                }
            }
            _ => {}
        }
    }
    ClassExtract {
        instance: instance.finish(),
        statics: statics.finish(),
    }
}

/// Extract per-class instance and static properties for a JavaScript/TypeScript
/// file, keyed by the class node's `source_start_byte`.
pub(crate) fn extract(
    file: &File,
    returns: Option<&HashMap<&str, Vec<String>>>,
    budget: Option<&(u64, String)>,
    failures: &mut Vec<crate::model::Diagnostic>,
) -> HashMap<usize, ClassExtract> {
    let mut out = HashMap::new();
    if !file.symbols.iter().any(|s| s.kind == "class") {
        return out;
    }
    let Some(tree) = super::js_scopes::Scan::parse_tree(file, budget.map(|(m, _)| *m)) else {
        report_parse_timeout(
            file,
            budget,
            failures,
            "relation-phase property parse failed; this.<prop> calls in this file get no typed-property edge",
        );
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
                if !props.instance.is_empty() || !props.statics.is_empty() {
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
    if !parent.is_some_and(|n| n.ty() == b"arguments") {
        return false;
    }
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
    /// Enclosing class whose instance properties `this.prop` may name.
    /// Cleared in static methods, object-literal methods, and nested functions.
    this_class: Option<usize>,
    /// Enclosing class that `this` itself names, including static methods.
    this_owner: Option<usize>,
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
        push_untyped_names(src, param, body_range, BindingSource::Parameter, out);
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
                    let annotated = annotated_type(param);
                    let ty =
                        inferred_value_type(src, annotated, param.field(b"value"), &empty, returns);
                    out.push(
                        name,
                        LocalBinding {
                            range: body_range.clone(),
                            kind: BindingKind::Value(ty),
                            source: BindingSource::Parameter,
                            declared: annotated.is_some(),
                        },
                    );
                } else {
                    push_untyped_names(src, pat, body_range.clone(), BindingSource::Parameter, out);
                }
            }
            b"identifier" => {
                out.push(
                    text(src, param),
                    LocalBinding {
                        range: body_range.clone(),
                        kind: BindingKind::Value(None),
                        source: BindingSource::Parameter,
                        declared: false,
                    },
                );
            }
            b"assignment_pattern" => {
                if let Some(left) = param.field(b"left") {
                    if left.ty() == b"identifier" {
                        let ty =
                            inferred_value_type(src, None, param.field(b"right"), &empty, returns);
                        out.push(
                            text(src, left),
                            LocalBinding {
                                range: body_range.clone(),
                                kind: BindingKind::Value(ty),
                                source: BindingSource::Parameter,
                                declared: false,
                            },
                        );
                    } else {
                        push_untyped_names(
                            src,
                            left,
                            body_range.clone(),
                            BindingSource::Parameter,
                            out,
                        );
                    }
                }
            }
            _ => {
                push_untyped_names(
                    src,
                    param,
                    body_range.clone(),
                    BindingSource::Parameter,
                    out,
                );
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
    let mut stack = vec![(node, parent, grandparent, depth, ctx.clone())];
    while let Some((node, parent, grandparent, depth, ctx)) = stack.pop() {
        walk_bindings_node(
            src,
            node,
            parent,
            grandparent,
            depth,
            &ctx,
            returns,
            out,
            &mut stack,
        );
    }
}

fn walk_bindings_node(
    src: &[u8],
    node: Node,
    parent: Option<Node>,
    grandparent: Option<Node>,
    depth: u32,
    ctx: &BindCtx,
    returns: Option<&HashMap<&str, Vec<String>>>,
    out: &mut LocalBindings,
    stack: &mut Vec<(Node, Option<Node>, Option<Node>, u32, BindCtx)>,
) {
    if depth >= super::LIMIT {
        return;
    }
    let mut next_ctx = ctx.clone();

    match node.ty() {
        b"class" | b"class_declaration" | b"abstract_class_declaration" => {
            if ctx.in_inner {
                if let Some(name) = node.field(b"name") {
                    let class_name = text(src, name);
                    out.push(
                        class_name,
                        LocalBinding {
                            range: ctx.block.clone(),
                            kind: BindingKind::Value(
                                is_valid_type_name(class_name).then(|| class_name.to_owned()),
                            ),
                            source: BindingSource::Local,
                            declared: is_valid_type_name(class_name),
                        },
                    );
                }
            }
            next_ctx.this_class = Some(node.start());
            next_ctx.this_owner = Some(node.start());
            next_ctx.block = node.start()..node.end();
        }
        b"method_definition" => {
            let static_method = has_keyword(src, node, b"static");
            let class_method = parent.is_some_and(|p| p.ty() == b"class_body");
            let body_range = node.start()..node.end();
            out.nested.push(body_range.clone());
            record_callable_params(src, node, body_range.clone(), returns, false, out);
            next_ctx.block = body_range.clone();
            next_ctx.function = body_range;
            next_ctx.in_inner = true;
            if !class_method {
                // Object-literal methods rebind `this` away from the enclosing class.
                next_ctx.this_class = None;
                next_ctx.this_owner = None;
            } else if static_method {
                // Static `this` is the class, not an instance with properties.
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
                            declared: false,
                        },
                    );
                }
            }
            let body_range = node.start()..node.end();
            out.nested.push(body_range.clone());
            record_callable_params(src, node, body_range.clone(), returns, false, out);
            next_ctx.block = body_range.clone();
            next_ctx.function = body_range;
            next_ctx.in_inner = true;
            next_ctx.this_class = None;
            next_ctx.this_owner = None;
        }
        b"function_expression" | b"generator_function" => {
            let body_range = node.start()..node.end();
            out.nested.push(body_range.clone());
            let skip_first = is_dynamic_import_then_callback(src, parent, grandparent);
            record_callable_params(src, node, body_range.clone(), returns, skip_first, out);
            next_ctx.block = body_range.clone();
            next_ctx.function = body_range;
            next_ctx.in_inner = true;
            next_ctx.this_class = None;
            next_ctx.this_owner = None;
        }
        b"arrow_function" => {
            let body_range = node.start()..node.end();
            out.nested.push(body_range.clone());
            let skip_first = is_dynamic_import_then_callback(src, parent, grandparent);
            record_callable_params(src, node, body_range.clone(), returns, skip_first, out);
            next_ctx.block = body_range.clone();
            next_ctx.function = body_range;
            next_ctx.in_inner = true;
            // Arrow functions inherit `this_class` and `this_owner` from the enclosing class or method.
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
                push_untyped_names(src, param, range.clone(), BindingSource::Local, out);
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
                        let annotated = annotated_type(child);
                        // An explicit annotation wins over a `this.prop` alias,
                        // including `any`/`unknown` and a typed local whose
                        // property itself has no declared type. `this` itself
                        // is not a receiver type name, so `const that: this = this`
                        // still aliases the enclosing instance.
                        let this_alias_ok = annotated.is_none_or(|ty| annotated_this(src, ty));
                        if this_alias_ok {
                            if let (Some(class_start), Some(value)) = (ctx.this_owner, val) {
                                if is_this_expr(value) {
                                    out.push_after_init(
                                        name,
                                        scope.clone(),
                                        child.start(),
                                        child.end(),
                                        LocalBinding {
                                            range: scope.clone(),
                                            kind: BindingKind::ThisReceiver { class_start },
                                            source: BindingSource::Local,
                                            declared: annotated.is_some(),
                                        },
                                    );
                                    continue;
                                }
                                if annotated.is_none() {
                                    if let (Some(class_start), Some(prop)) =
                                        (ctx.this_class, this_member_property(src, value))
                                    {
                                        out.push_after_init(
                                            name,
                                            scope.clone(),
                                            child.start(),
                                            child.end(),
                                            LocalBinding {
                                                range: scope.clone(),
                                                kind: BindingKind::ThisProperty {
                                                    class_start,
                                                    prop,
                                                },
                                                source: BindingSource::Property,
                                                declared: false,
                                            },
                                        );
                                        continue;
                                    }
                                }
                            }
                        }
                        let locals = if annotated.is_some() {
                            HashMap::new()
                        } else {
                            out.rhs_typed_locals(src, val, child.start())
                        };
                        let ty = inferred_value_type(src, annotated, val, &locals, returns);
                        let source = if annotated.is_none()
                            && ty.is_some()
                            && val.is_some_and(|value| factory_initializer(src, value))
                        {
                            BindingSource::Factory
                        } else {
                            BindingSource::Local
                        };
                        out.push_after_init(
                            name,
                            scope.clone(),
                            child.start(),
                            child.end(),
                            LocalBinding {
                                range: scope.clone(),
                                kind: BindingKind::Value(ty),
                                source,
                                declared: annotated.is_some(),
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
                                            declared: false,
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
                                                declared: false,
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
                                                    declared: false,
                                                },
                                            );
                                        } else {
                                            push_untyped_names(
                                                src,
                                                v,
                                                scope.clone(),
                                                BindingSource::Local,
                                                out,
                                            );
                                        }
                                    }
                                }
                                _ => {
                                    push_untyped_names(
                                        src,
                                        item,
                                        scope.clone(),
                                        BindingSource::Local,
                                        out,
                                    );
                                }
                            }
                        }
                    } else {
                        push_untyped_names(src, pat, scope.clone(), BindingSource::Local, out);
                    }
                }
            }
        }
        b"assignment_expression" => {
            if ctx.in_inner {
                if let (Some(left), Some(right)) = (node.field(b"left"), node.field(b"right")) {
                    if left.ty() == b"identifier" {
                        let name = text(src, left);
                        if let Some((end, source, previous, declared)) = out
                            .at(name, node.start())
                            .map(|b| (b.range.end, b.source, b.kind.clone(), b.declared))
                        {
                            let this_alias = (!declared)
                                .then(|| ctx.this_owner.filter(|_| is_this_expr(right)))
                                .flatten();
                            let alias = (!declared)
                                .then(|| ctx.this_class.zip(this_member_property(src, right)))
                                .flatten();
                            if let Some(class_start) = this_alias {
                                out.push(
                                    name,
                                    LocalBinding {
                                        range: node.start()..end,
                                        kind: BindingKind::ThisReceiver { class_start },
                                        source: BindingSource::Local,
                                        declared: false,
                                    },
                                );
                            } else if let Some((class_start, prop)) = alias {
                                out.push(
                                    name,
                                    LocalBinding {
                                        range: node.start()..end,
                                        kind: BindingKind::ThisProperty { class_start, prop },
                                        source: BindingSource::Property,
                                        declared: false,
                                    },
                                );
                            } else {
                                let locals = out.rhs_typed_locals(src, Some(right), node.start());
                                let mut ty =
                                    inferred_value_type(src, None, Some(right), &locals, returns);
                                let mut keep_declared = false;
                                if ty.is_none() && declared {
                                    if let BindingKind::Value(Some(prev)) = previous {
                                        ty = Some(prev);
                                        keep_declared = true;
                                    }
                                }
                                let source = if keep_declared {
                                    source
                                } else if ty.is_some() && factory_initializer(src, right) {
                                    BindingSource::Factory
                                } else if ty.is_some() {
                                    BindingSource::Local
                                } else {
                                    source
                                };
                                out.push(
                                    name,
                                    LocalBinding {
                                        range: node.start()..end,
                                        kind: BindingKind::Value(ty),
                                        source,
                                        declared: keep_declared,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

    for child in node.children().into_iter().rev() {
        stack.push((child, Some(node), parent, depth + 1, next_ctx.clone()));
    }
}

/// Extract block-scoped local, parameter, catch, arrow, and `this`-destructured
/// bindings across a JS/TS file from its syntax tree.
pub(crate) fn extract_bindings(
    file: &File,
    returns: Option<&HashMap<&str, Vec<String>>>,
    budget: Option<&(u64, String)>,
    failures: &mut Vec<crate::model::Diagnostic>,
) -> Option<LocalBindings> {
    #[cfg(test)]
    JS_BINDING_PARSE_COUNT.with(|count| count.set(count.get() + 1));
    let Some(tree) = super::js_scopes::Scan::parse_tree(file, budget.map(|(m, _)| *m)) else {
        report_parse_timeout(
            file,
            budget,
            failures,
            "relation-phase binding parse failed; local shadowing and inferred receivers in this file may be missing",
        );
        return None;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let program = root.start()..root.end();
    let ctx = BindCtx {
        block: program.clone(),
        function: program,
        in_inner: false,
        this_class: None,
        this_owner: None,
    };
    let mut out = LocalBindings::default();
    walk_bindings(&file.content, root, None, None, 0, &ctx, returns, &mut out);
    out.reveal_nested_tdz();
    Some(out)
}
