//! Go declaration and receiver facts. Only compact paths leave the syntax tree.
use super::*;
pub(crate) mod sites;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Dispatch {
    pub dot_imports: HashMap<String, HashSet<String>>,
    pub package_types: HashSet<String>,
    #[serde(with = "globals")]
    pub globals: HashMap<(String, String, String), Option<(String, Receiver)>>,
    pub embedded: HashMap<String, Vec<String>>,
    // Keep generic embedding separate from dispatch, which cannot
    // substitute type arguments when resolving promoted methods.
    pub generic_bases: HashMap<String, Vec<String>>,
    pub interface_bases: HashMap<String, Vec<String>>,
    pub plans: HashMap<String, Plan>,
    pub fields: HashMap<String, HashMap<String, String>>,
    pub interfaces: HashMap<String, usize>,
    pub results: HashMap<String, String>,
    pub pointers: HashSet<String>,
    pub packages: HashMap<String, String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Plan {
    incomplete: bool,
    pub flat: HashSet<String>,
    pub sites: Vec<(Receiver, String, String, Selector)>,
}

// Fits the padding previously occupied by the flat flag. A field token
// follows its operand and dot, so byte zero cannot be a selector offset.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Selector {
    pub flat: bool,
    pub offset: Option<std::num::NonZeroU32>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Receiver {
    pub root: String,
    pub factory: bool,
    pub new_type: Option<String>,
    pub global: bool,
    first_multi: bool,
    pub addressable: bool,
    /// Bit i marks an addressable local after i selectors.
    pub stored_at: u16,
    pub steps: Vec<String>,
}

// A single declared result determines the next receiver, including when
// the declaration is an interface requirement with no known implementer.
fn single_result(decl: Node) -> Option<Node> {
    if decl.field(b"type_parameters").is_some() {
        return None;
    }
    let r = decl.field(b"result")?;
    if r.ty() != b"parameter_list" {
        return Some(r);
    }
    match children(r).as_slice() {
        [p] if p
            .children()
            .iter()
            .filter(|c| c.ty() == b"identifier")
            .count()
            <= 1 =>
        {
            p.field(b"type")
        }
        _ => None,
    }
}

fn children(n: Node) -> Vec<Node> {
    n.children()
        .into_iter()
        .filter(|c| c.ty() != b"comment")
        .collect()
}

// Mirror Go's AST-based goDispatchType. Read the named nodes, not their
// intervening whitespace, comments, parentheses or generic arguments.
fn dispatch_type(mut node: Node, src: &str) -> String {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut name = String::new();
    loop {
        match node.ty() {
            b"type_identifier" | b"identifier" => {
                name.push_str(text(node));
                return name;
            }
            b"qualified_type" | b"selector_expression" => {
                let parts = children(node);
                let [package, member] = parts.as_slice() else {
                    return String::new();
                };
                if !matches!(package.ty(), b"identifier" | b"package_identifier") {
                    return String::new();
                }
                return format!("{name}{}.{}", text(*package), text(*member));
            }
            b"pointer_type" => name.push('*'),
            b"unary_expression" if text(node).starts_with('*') => name.push('*'),
            // A callable may be an instantiated function or a conversion.
            // Like goDispatchType, peel its wrappers before looking it up.
            b"parenthesized_type"
            | b"generic_type"
            | b"parenthesized_expression"
            | b"index_expression"
            | b"type_instantiation_expression" => {}
            _ => return String::new(),
        }
        let Some(inner) = children(node).first().copied() else {
            return String::new();
        };
        node = inner;
    }
}

impl Dispatch {
    pub(crate) fn merge(&mut self, part: Self) {
        self.packages.extend(part.packages);
        self.dot_imports.extend(part.dot_imports);
        self.package_types.extend(part.package_types);
        self.pointers.extend(part.pointers);
        self.fields.extend(part.fields);
        self.embedded.extend(part.embedded);
        self.interface_bases.extend(part.interface_bases);
        self.generic_bases.extend(part.generic_bases);
        self.results.extend(part.results);
        self.plans.extend(part.plans);
        self.interfaces.extend(part.interfaces);
        for (key, value) in part.globals {
            self.globals
                .entry(key)
                .and_modify(|g| *g = None)
                .or_insert(value);
        }
    }

    pub(crate) fn scan(&mut self, f: &File, masks: &[(usize, usize)]) {
        let Ok(src) = std::str::from_utf8(&f.content) else {
            return;
        };
        let mut parser = Parser::new(unsafe { tree_sitter_go() });
        let Some(mut tree) = parser.parse(src.as_bytes()) else {
            return;
        };
        // The pinned grammar assumes new takes a type, even when shadowed.
        // Reuse the value scanner's retry so new(expr) cannot hide other calls.
        if unsafe { ts_tree_root_node(tree.0) }.has_error() {
            let Some(retry) = go_gap::retry_new_expression(src.as_bytes()) else {
                return;
            };
            tree = retry;
        }
        let root = unsafe { ts_tree_root_node(tree.0) };
        if !root
            .children()
            .iter()
            .any(|node| node.ty() == b"package_clause")
        {
            return;
        }
        let by_offset: HashMap<_, _> = f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "type" | "function" | "method"))
            .map(|s| (s.source_start_byte, &s.id))
            .collect();
        let text = |n: Node| &src[n.start()..n.end()];
        for decl in root.children() {
            match decl.ty() {
                b"package_clause" => {
                    if let Some(name) = children(decl).first() {
                        self.packages.insert(f.path.clone(), text(*name).to_owned());
                    }
                }
                b"import_declaration" => {
                    let mut specs = decl.children();
                    while let Some(spec) = specs.pop() {
                        if spec.ty() == b"import_spec_list" {
                            specs.extend(spec.children());
                            continue;
                        }
                        if spec.ty() == b"import_spec"
                            && spec.field(b"name").is_some_and(|n| text(n) == ".")
                        {
                            if let Some(path) = spec.field(b"path") {
                                self.dot_imports.entry(f.path.clone()).or_default().insert(
                                    text(path).trim_matches(['"', char::from(96)]).to_owned(),
                                );
                            }
                        }
                    }
                }
                b"var_declaration" => {
                    let Some(pkg) = self.packages.get(&f.path) else {
                        continue;
                    };
                    let dir = f.path.rsplit_once('/').map_or("", |(d, _)| d);
                    let mut specs = decl.children();
                    while let Some(n) = specs.pop() {
                        if n.ty() == b"var_spec_list" {
                            specs.extend(n.children());
                            continue;
                        }
                        if n.ty() != b"var_spec" {
                            continue;
                        }
                        for (id, mut p) in variables(n, src, &Scope::default()) {
                            if p.global || !p.steps.is_empty() {
                                p = Receiver::default()
                            }
                            let key = (dir.into(), pkg.clone(), text(id).to_string());
                            self.globals
                                .entry(key)
                                .and_modify(|g| *g = None)
                                .or_insert_with(|| Some((f.path.clone(), p.clone())));
                        }
                    }
                }
                b"type_declaration" => {
                    for spec in decl.children() {
                        if !matches!(spec.ty(), b"type_spec" | b"type_alias") {
                            continue;
                        }
                        if let Some(id) = by_offset.get(&spec.start()) {
                            self.package_types.insert((*id).clone());
                        }
                        let generic = spec.field(b"type_parameters").is_some();
                        if spec.ty() != b"type_spec" {
                            continue;
                        }
                        let (Some(&id), Some(ty)) =
                            (by_offset.get(&spec.start()), spec.field(b"type"))
                        else {
                            continue;
                        };
                        match ty.ty() {
                            b"interface_type" => {
                                let reqs = children(ty);
                                let bases = self.interface_bases.entry(id.clone()).or_default();
                                for &req in &reqs {
                                    if req.ty() == b"type_elem" {
                                        // A union or ~T constraint is not an embedded interface.
                                        if let [elem] = children(req).as_slice() {
                                            let name = dispatch_type(*elem, src);
                                            if !name.is_empty() {
                                                bases.push(name);
                                            }
                                        }
                                    }
                                    if generic {
                                        continue;
                                    }
                                    if let (Some(&method), Some(t)) =
                                        (by_offset.get(&req.start()), single_result(req))
                                    {
                                        self.results.insert(method.clone(), dispatch_type(t, src));
                                    }
                                }
                                if !generic
                                    && reqs
                                        .iter()
                                        .all(|r| matches!(r.ty(), b"method_elem" | b"method_spec"))
                                {
                                    self.interfaces.insert(id.clone(), reqs.len());
                                }
                            }
                            b"struct_type" => {
                                if generic {
                                    for field in ty.children().into_iter().flat_map(Node::children)
                                    {
                                        if field.field(b"name").is_none() {
                                            if let Some(t) = field.field(b"type") {
                                                self.generic_bases
                                                    .entry(id.clone())
                                                    .or_default()
                                                    .push(dispatch_type(t, src));
                                            }
                                        }
                                    }
                                    continue;
                                }
                                let fields = self.fields.entry(id.clone()).or_default();
                                for field in ty.children().into_iter().flat_map(Node::children) {
                                    let Some(t) = field.field(b"type") else {
                                        continue;
                                    };
                                    if field.field(b"name").is_none() {
                                        let mut ty = dispatch_type(t, src);
                                        if text(field).starts_with('*') && !ty.starts_with('*') {
                                            ty.insert(0, '*')
                                        }
                                        let name = ty
                                            .trim_start_matches('*')
                                            .rsplit('.')
                                            .next()
                                            .unwrap_or("");
                                        fields.insert(name.into(), ty.clone());
                                        self.embedded.entry(id.clone()).or_default().push(ty);
                                    }
                                    for name in field
                                        .children()
                                        .into_iter()
                                        .filter(|n| n.ty() == b"field_identifier")
                                    {
                                        fields
                                            .entry(text(name).into())
                                            .and_modify(String::clear)
                                            .or_insert_with(|| dispatch_type(t, src));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                b"function_declaration" | b"method_declaration" => {
                    let Some(&id) = by_offset.get(&decl.start()) else {
                        continue;
                    };
                    if decl
                        .field(b"receiver")
                        .and_then(|r| r.children().into_iter().find_map(|p| p.field(b"type")))
                        .is_some_and(|t| dispatch_type(t, src).starts_with('*'))
                    {
                        self.pointers.insert(id.clone());
                    }
                    if let Some(t) = single_result(decl) {
                        self.results.insert(id.clone(), dispatch_type(t, src));
                    }
                    if let Some(body) = decl.field(b"body").filter(|n| text(*n).contains('.')) {
                        let p = plan(
                            decl,
                            body,
                            src,
                            masks,
                            f.call_exclusions.validation().is_some(),
                        );
                        if !p.incomplete {
                            self.plans.insert(id.clone(), p);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Default)]
struct Scope<'a> {
    parent: Option<&'a Scope<'a>>,
    values: HashMap<String, Receiver>,
    shadow: HashSet<String>,
}

impl Scope<'_> {
    fn get(&self, name: &str) -> Option<&Receiver> {
        self.values.get(name).or_else(|| self.parent?.get(name))
    }
    fn shadows(&self, name: &str) -> bool {
        self.shadow.contains(name) || self.parent.is_some_and(|scope| scope.shadows(name))
    }
    fn bind(&mut self, name: &str, mut p: Receiver) {
        if self.values.contains_key(name)
            || p.steps.len() >= 16
            || (p.stored_at == 0 && self.shadows(p.root.trim_start_matches("*")))
        {
            p = Receiver::default()
        }
        p.stored_at |= 1 << p.steps.len();
        self.values.insert(name.into(), p);
    }
}

// Evaluate every RHS before installing any of the new names.
fn variables(n: Node, src: &str, bindings: &Scope) -> Vec<(Node, Receiver)> {
    let short = n.ty() == b"short_var_declaration";
    let ids: Vec<_> = if short {
        n.field(b"left").map(children).unwrap_or_default()
    } else {
        n.children()
            .into_iter()
            .filter(|c| c.ty() == b"identifier")
            .collect()
    };
    let rhs = n
        .field(if short { b"right" } else { b"value" })
        .map(children)
        .unwrap_or_default();
    let count = ids.len();
    ids.into_iter()
        .enumerate()
        .map(|(i, id)| {
            let p = if let Some(t) = n.field(b"type") {
                Receiver {
                    root: dispatch_type(t, src),
                    ..Default::default()
                }
            } else if count == rhs.len() {
                expr(rhs[i], src, bindings, 0).0
            } else {
                Receiver {
                    first_multi: short
                        && i == 0
                        && rhs.len() == 1
                        && rhs[0].ty() == b"call_expression",
                    ..Default::default()
                }
            };
            (id, p)
        })
        .collect()
}

fn plan(decl: Node, body: Node, src: &str, masks: &[(usize, usize)], measured: bool) -> Plan {
    let mut plan = Plan::default();
    let mut incomplete = false;
    scan_scope::<false>(
        decl,
        body,
        src,
        None,
        &mut |callee, bindings, call| {
            if call && callee.ty() == b"selector_expression" {
                record_selector(callee, src, masks, bindings, &mut plan, measured);
            }
        },
        &mut incomplete,
        0,
    );
    plan.incomplete = incomplete;
    plan
}

// Keep only facts needed to verify tokens selected by the resolver.
// A parameter, local value or local type can shadow a package function for
// part of a body. Its initializer still sees the preceding binding.
pub(super) fn validate_calls(root: Node, src: &[u8], facts: &mut super::call_sites::Validation) {
    let ranges = &mut facts.excluded;
    let Ok(src) = std::str::from_utf8(src) else {
        return;
    };
    let go = facts.go.get_or_insert_with(Default::default);
    for decl in root.children() {
        go.declaration(decl);
        let body = match decl.ty() {
            b"function_declaration" | b"method_declaration" => {
                if let Some(name) = decl.field(b"name") {
                    ranges.push(name.start()..name.end());
                }
                let Some(body) = decl.field(b"body") else {
                    continue;
                };
                body
            }
            b"var_declaration" => decl,
            _ => continue,
        };
        let mut incomplete = false;
        scan_scope::<true>(
            decl,
            body,
            src,
            None,
            &mut |callee, bindings, call| {
                if !call {
                    go.field(callee, bindings, src);
                } else if callee.ty() == b"selector_expression" {
                    if let (Some(base), Some(member)) =
                        (callee.field(b"operand"), callee.field(b"field"))
                    {
                        let name = &src[base.start()..base.end()];
                        if base.ty() == b"identifier"
                            && bindings.get(name).is_none()
                            && !bindings.shadows(name)
                        {
                            go.qualifiers.push(member.start() as u32);
                        }
                    }
                } else if callee.ty() == b"identifier" {
                    let name = &src[callee.start()..callee.end()];
                    if bindings.get(name).is_some() || bindings.shadows(name) {
                        facts.bindings.insert(callee.start(), None);
                    }
                }
            },
            &mut incomplete,
            0,
        );
        if incomplete {
            ranges.push(body.start()..body.end());
        }
    }
    // The receiver pass uses binary search for unshadowed package names.
    go.qualifiers.sort_unstable();
}

fn scan_scope<const FIELDS: bool>(
    decl: Node,
    body: Node,
    src: &str,
    parent: Option<&Scope>,
    visit_call: &mut impl FnMut(Node, &Scope, bool),
    incomplete: &mut bool,
    depth: usize,
) {
    if depth >= 64 {
        *incomplete = true;
        return;
    }
    let text = |n: Node| &src[n.start()..n.end()];
    let mut bindings = Scope {
        parent,
        ..Default::default()
    };
    if let Some(recv) = decl.field(b"receiver") {
        let mut stack = vec![recv];
        while let Some(n) = stack.pop() {
            if n.ty() == b"type_arguments" {
                bindings
                    .shadow
                    .extend(children(n).into_iter().map(|arg| text(arg).to_string()));
            } else {
                stack.extend(n.children());
            }
        }
    }
    for list in [
        decl.field(b"type_parameters"),
        decl.field(b"parameters"),
        decl.field(b"receiver"),
        decl.field(b"result"),
    ]
    .into_iter()
    .flatten()
    {
        for p in list.children() {
            for n in p.children().into_iter().filter(|c| c.ty() == b"identifier") {
                if list.ty() == b"type_parameter_list" {
                    bindings.shadow.insert(text(n).into());
                    continue;
                }
                let root = p
                    .field(b"type")
                    .map(|t| dispatch_type(t, src))
                    .unwrap_or_default();
                bindings.bind(
                    text(n),
                    Receiver {
                        root,
                        ..Default::default()
                    },
                );
            }
        }
    }
    // Process initializers in the enclosing environment and install
    // their names on exit. Nested blocks inherit only visible bindings.
    let mut todo = vec![(body, false)];
    while let Some((n, exiting)) = todo.pop() {
        if !exiting
            && matches!(
                n.ty(),
                b"var_spec"
                    | b"const_spec"
                    | b"short_var_declaration"
                    | b"range_clause"
                    | b"receive_statement"
            )
        {
            todo.push((n, true));
            todo.extend(n.children().into_iter().rev().map(|c| (c, false)));
            continue;
        }
        match n.ty() {
            b"block"
            | b"if_statement"
            | b"for_statement"
            | b"expression_switch_statement"
            | b"type_switch_statement"
            | b"expression_case"
            | b"type_case"
            | b"default_case"
            | b"communication_case"
                if n.start() != body.start() || n.end() != body.end() =>
            {
                scan_scope::<FIELDS>(
                    n,
                    n,
                    src,
                    Some(&bindings),
                    visit_call,
                    incomplete,
                    depth + 1,
                );
                continue;
            }
            b"func_literal" => {
                if let Some(body) = n.field(b"body") {
                    scan_scope::<FIELDS>(
                        n,
                        body,
                        src,
                        Some(&bindings),
                        visit_call,
                        incomplete,
                        depth + 1,
                    );
                }
                continue;
            }
            b"type_spec" | b"type_alias" => {
                if let Some(name) = n.field(b"name") {
                    bindings.shadow.insert(text(name).into());
                }
            }
            b"var_spec" | b"const_spec" | b"short_var_declaration" => {
                for (id, p) in variables(n, src, &bindings) {
                    if text(id) != "_"
                        && (n.ty() != b"short_var_declaration"
                            || !bindings.values.contains_key(text(id)))
                    {
                        bindings.bind(text(id), p)
                    }
                }
            }
            b"range_clause" | b"type_switch_statement" | b"receive_statement"
                if n.all_children().iter().any(|c| c.ty() == b":=") =>
            {
                if let Some(left) = n.field(b"left").or_else(|| n.field(b"alias")) {
                    for id in left.children() {
                        bindings.bind(text(id), Receiver::default())
                    }
                }
            }
            b"selector_expression" if FIELDS => visit_call(n, &bindings, false),
            b"call_expression" => {
                if let Some(callee) = n.field(b"function") {
                    visit_call(callee, &bindings, true);
                }
            }
            _ => {}
        }
        if !exiting {
            todo.extend(n.children().into_iter().rev().map(|c| (c, false)));
        }
    }
}

fn record_selector(
    sel: Node,
    src: &str,
    masks: &[(usize, usize)],
    bindings: &Scope,
    plan: &mut Plan,
    measured: bool,
) {
    let text = |n: Node| &src[n.start()..n.end()];
    let (Some(base), Some(method)) = (sel.field(b"operand"), sel.field(b"field")) else {
        return;
    };
    if masks
        .iter()
        .any(|&(a, b)| a <= sel.start() && sel.start() < b)
    {
        return;
    }
    let (p, detail) = expr(base, src, bindings, 0);
    let offset = if measured {
        std::num::NonZeroU32::new(method.start() as u32)
    } else {
        None
    };
    let method = text(method);
    let known = !p.root.is_empty()
        && (p.stored_at != 0 || !bindings.shadows(p.root.trim_start_matches('*')));
    // Only the lexical receiver can qualify this site for flat lookup.
    let flat = base.ty() == b"identifier" && bindings.get(text(base)).is_none_or(|b| b.first_multi);
    // Even an unresolved first result participates in per-site flat lookup.
    if known || (flat && p.first_multi) {
        plan.sites.push((
            p,
            method.into(),
            format!("{detail}.{method}"),
            Selector { flat, offset },
        ));
    } else if flat {
        plan.flat.insert(format!("{}.{method}", text(base)));
    }
}

fn expr(mut n: Node, src: &str, bindings: &Scope, depth: usize) -> (Receiver, String) {
    if depth >= 16 {
        return Default::default();
    }
    // Parentheses do not consume a selector step in Go's ast.Unparen.
    while n.ty() == b"parenthesized_expression" {
        let Some(inner) = children(n).first().copied() else {
            return Default::default();
        };
        n = inner;
    }
    let text = |n: Node| &src[n.start()..n.end()];
    match n.ty() {
        b"identifier" => {
            let mut p = bindings.get(text(n)).cloned().unwrap_or_else(|| Receiver {
                root: text(n).into(),
                global: true,
                ..Default::default()
            });
            if p.stored_at & 1 != 0 {
                p.addressable = true
            }
            return (p, text(n).into());
        }
        b"unary_expression" if text(n).starts_with('&') => {
            if let Some(v) = n.field(b"operand") {
                let (mut p, s) = expr(v, src, bindings, depth + 1);
                p.addressable = true;
                return (p, format!("(&{s})"));
            }
        }
        b"composite_literal" => {
            if let Some(t) = n.field(b"type") {
                let root = dispatch_type(t, src);
                let detail = format!("{root}{{}}");
                return (
                    Receiver {
                        root,
                        ..Default::default()
                    },
                    detail,
                );
            }
        }
        b"selector_expression" | b"call_expression" | b"type_conversion_expression" => {
            let call = n.ty() != b"selector_expression";
            let Some(fun) = n
                .field(b"function")
                .or_else(|| n.field(b"type"))
                .or((!call).then_some(n))
            else {
                return Default::default();
            };
            if let (Some(base), Some(field)) = (fun.field(b"operand"), fun.field(b"field")) {
                if !call || base.ty() != b"identifier" || bindings.get(text(base)).is_some() {
                    let (mut p, s) = expr(base, src, bindings, depth + 1);
                    let step = format!("{}{}", text(field), if call { "()" } else { "" });
                    let detail = format!("{s}.{step}");
                    p.steps.push(step);
                    return (p, detail);
                }
            }
            if call {
                let root = dispatch_type(fun, src);
                if root.is_empty() || bindings.get(&root).is_some() {
                    return Default::default();
                }
                // Resolve package-level shadowing after merging all files.
                let new_type = (root == "new")
                    .then(|| {
                        let args = children(n.field(b"arguments")?);
                        let [arg] = args.as_slice() else { return None };
                        let name = dispatch_type(*arg, src);
                        let base = name.split('.').next()?;
                        (!name.is_empty()
                            && bindings.get(base).is_none()
                            && !bindings.shadows(base))
                        .then(|| format!("*{name}"))
                    })
                    .flatten();
                let detail = format!("{root}()");
                return (
                    Receiver {
                        root,
                        factory: true,
                        new_type,
                        ..Default::default()
                    },
                    detail,
                );
            }
        }
        _ => {}
    }
    Default::default()
}

// JSON objects cannot use the tuple (directory, package, name) as a key.
mod globals {
    use super::*;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    type Key = (String, String, String);
    type Value = Option<(String, Receiver)>;
    pub(super) fn serialize<S: Serializer>(
        m: &HashMap<Key, Value>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        m.iter().collect::<Vec<_>>().serialize(s)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<HashMap<Key, Value>, D::Error> {
        Ok(Vec::<(Key, Value)>::deserialize(d)?.into_iter().collect())
    }
}
