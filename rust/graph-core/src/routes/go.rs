// Placement is a property of the constructed router, including uses that
// follow its registrations. Collect evidence before emitting any edges.
// Local bindings are keyed by their declaring identifier's byte offset so
// shadowing, nested closures, and inner blocks never collide across scopes.
use super::*;

type FnKey<'a> = (&'a str, &'a str); // (receiver type name or "", function/method name)

pub(super) struct PkgRouter<'a> {
    pub name: &'a str,
    pub decl_start: usize,
    pub fw: &'static str,
    pub unplaced: bool,
}

#[derive(Default)]
pub(super) struct Placements<'a> {
    pub served: HashSet<usize>,
    pub hidden: HashSet<usize>,
    pub hidden_fields: HashSet<&'a str>,
    pub rewritten_decls: HashSet<usize>,
    pub imports: HashMap<&'a str, &'static str>,
    pub router_fields: HashMap<&'a str, &'static str>,
    pub embedded_routers: HashMap<&'a str, &'static str>,
    pub pkg_consts: HashMap<&'a str, String>,
    pub pkg_routers: Vec<PkgRouter<'a>>,
    pub pkg_vars: HashSet<&'a str>,
    pub unplaced_params: HashSet<usize>,
    mounts: HashMap<usize, (usize, String)>,
    field_alias_decls: HashMap<usize, &'a str>,
}

const DEFAULT_FRAMEWORKS: &[&str] = &[
    "http",
    "httptest",
    "echo",
    "gin",
    "fiber",
    "chi",
    "mux",
    "httprouter",
];

#[inline]
pub(super) fn charge(budget: &mut usize, steps: usize) -> bool {
    match budget.checked_sub(steps) {
        Some(left) => {
            *budget = left;
            true
        }
        None => false,
    }
}

pub(super) fn is_scope_node(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"block"
            | b"if_statement"
            | b"for_statement"
            | b"expression_switch_statement"
            | b"type_switch_statement"
            | b"select_statement"
            | b"communication_case"
            | b"expression_case"
            | b"func_literal"
    )
}

/// Shared Go declaration extractor for lexical scope tracking across all passes.
/// Returns `Some((is_def, names_with_decl_start, optional_rhs_node))`:
/// - `is_def == true` means these names introduce new lexical bindings (after
///   evaluating `optional_rhs_node`, if present).
/// - `is_def == false` means these names assign to existing bindings (e.g. `=` in
///   `range_clause` or `receive_statement`).
pub(super) fn scope_decl_nodes<'a>(
    node: Node,
    src: &'a str,
) -> Option<(bool, Vec<(&'a str, usize)>, Option<Node>)> {
    let text = |n: Node| &src[n.start()..n.end()];
    match node.ty() {
        b"parameter_declaration" => Some((true, param_nodes(node, src), None)),
        b"short_var_declaration" => {
            let names = node
                .field(b"left")
                .map(list_items)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|i| {
                    let i = unparen(i);
                    (i.ty() == b"identifier").then(|| (text(i), i.start()))
                })
                .collect();
            Some((true, names, node.field(b"right")))
        }
        b"var_spec" | b"const_spec" => {
            Some((true, spec_name_nodes(node, src), node.field(b"value")))
        }
        b"range_clause" | b"receive_statement" => {
            let names = node
                .field(b"left")
                .map(list_items)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|i| {
                    let i = unparen(i);
                    (i.ty() == b"identifier").then(|| (text(i), i.start()))
                })
                .collect();
            Some((has_short_define(node), names, node.field(b"right")))
        }
        b"type_switch_statement" if has_short_define(node) => {
            let names = node
                .field(b"alias")
                .map(list_items)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|i| {
                    let i = unparen(i);
                    (i.ty() == b"identifier").then(|| (text(i), i.start()))
                })
                .collect();
            Some((true, names, None))
        }
        _ => None,
    }
}

/// Descend through grouped `var_spec_list` / `const_spec_list` wrappers so
/// multi-line `var ( ... )` and `const ( ... )` blocks yield every spec.
fn decl_specs(decl: Node, spec_ty: &[u8], list_ty: &[u8]) -> Vec<Node> {
    let mut out = Vec::new();
    let mut stack = decl.children();
    while let Some(child) = stack.pop() {
        if child.ty() == list_ty {
            stack.extend(child.children().into_iter().rev());
        } else if child.ty() == spec_ty {
            out.push(child);
        }
    }
    out.sort_by_key(|n| n.start());
    out
}

fn framework_for_path(path: &str) -> Option<&'static str> {
    match path {
        "net/http" => Some("http"),
        "net/http/httptest" => Some("httptest"),
        p if p.contains("labstack/echo") => Some("echo"),
        p if p.contains("gin-gonic/gin") => Some("gin"),
        p if p.contains("gofiber/fiber") => Some("fiber"),
        p if p.contains("go-chi/chi") => Some("chi"),
        p if p.contains("gorilla/mux") => Some("mux"),
        p if p.contains("julienschmidt/httprouter") => Some("httprouter"),
        _ => None,
    }
}

pub(super) fn framework_of(pkg: &str, imports: &HashMap<&str, &'static str>) -> &'static str {
    if let Some(&fw) = imports.get(pkg) {
        return fw;
    }
    DEFAULT_FRAMEWORKS
        .iter()
        .copied()
        .find(|&fw| fw == pkg)
        .unwrap_or("")
}

pub(super) fn unquote_go_string(raw: &str) -> Option<String> {
    crate::syntax::go_dispatch::literals::unquote(raw)
}

pub(super) fn go_imports<'a>(root: Node, src: &'a str) -> HashMap<&'a str, &'static str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut imports = HashMap::new();
    for decl in root.children() {
        if decl.ty() != b"import_declaration" {
            continue;
        }
        for spec in decl_specs(decl, b"import_spec", b"import_spec_list") {
            let Some(path_node) = spec.field(b"path") else {
                continue;
            };
            let raw = text(path_node);
            let Some(path) = raw
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| raw.strip_prefix('`').and_then(|s| s.strip_suffix('`')))
            else {
                continue;
            };
            let unescaped;
            let lookup_path = if raw.starts_with('"') && path.contains('\\') {
                let Some(u) = unquote_go_string(raw) else {
                    continue;
                };
                unescaped = u;
                unescaped.as_str()
            } else {
                path
            };
            let name = if let Some(alias) = spec.field(b"name") {
                text(alias)
            } else {
                let mut parts = path.split('/').rev();
                let last = parts.next().unwrap_or("");
                let seg = if last.starts_with('v')
                    && last.len() > 1
                    && last[1..].bytes().all(|b| b.is_ascii_digit())
                {
                    parts.next().unwrap_or(last)
                } else {
                    last
                };
                seg.strip_prefix("go-").unwrap_or(seg)
            };
            if matches!(name, "" | "_" | ".") {
                continue;
            }
            imports.insert(name, framework_for_path(lookup_path).unwrap_or(""));
        }
    }
    imports
}

pub(super) fn unparen(mut node: Node) -> Node {
    while node.ty() == b"parenthesized_expression" {
        let Some(inner) = node.children().into_iter().find(|c| c.ty() != b"comment") else {
            break;
        };
        node = inner;
    }
    node
}

fn unstar(mut node: Node) -> Node {
    loop {
        node = unparen(node);
        if node.ty() == b"pointer_type" {
            if let Some(inner) = node.children().into_iter().find(|c| c.ty() != b"comment") {
                node = inner;
                continue;
            }
        }
        break;
    }
    node
}

fn is_field_root_pair(fw: &str, name: &str) -> bool {
    matches!(
        (fw, name),
        ("http", "ServeMux")
            | ("chi", "Mux")
            | ("gin", "Engine")
            | ("echo", "Echo")
            | ("fiber", "App")
            | ("mux", "Router")
            | ("httprouter", "Router")
    )
}

/// Classify a parameter or typed `var` type node as a root router type.
/// Returns `Some((framework, unplaced))` for recognized root types,
/// or `None` for group/interface/non-router/unknown types.
pub(super) fn param_root_type(
    ty: Node,
    src: &str,
    imports: &HashMap<&str, &'static str>,
) -> Option<(&'static str, bool)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let ty = unstar(ty);
    if ty.ty() != b"qualified_type" {
        return None;
    }
    let (Some(pkg), Some(name)) = (ty.field(b"package"), ty.field(b"name")) else {
        return None;
    };
    let fw = framework_of(text(pkg), imports);
    match (fw, text(name)) {
        ("http", "ServeMux") | ("gin", "Engine") | ("echo", "Echo") | ("httprouter", "Router") => {
            Some((fw, false))
        }
        ("fiber", "App") | ("chi", "Mux") => Some((fw, true)),
        _ => None,
    }
}

fn type_framework(
    ty: Node,
    src: &str,
    imports: &HashMap<&str, &'static str>,
) -> Option<&'static str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let ty = unstar(ty);
    match ty.ty() {
        b"qualified_type" => {
            let (Some(pkg), Some(name)) = (ty.field(b"package"), ty.field(b"name")) else {
                return None;
            };
            let fw = framework_of(text(pkg), imports);
            is_field_root_pair(fw, text(name)).then_some(fw)
        }
        b"selector_expression" => {
            let (Some(pkg), Some(name)) = (ty.field(b"operand"), ty.field(b"field")) else {
                return None;
            };
            if pkg.ty() != b"identifier" {
                return None;
            }
            let fw = framework_of(text(pkg), imports);
            is_field_root_pair(fw, text(name)).then_some(fw)
        }
        _ => None,
    }
}

fn bare_type_name<'a>(mut ty: Node, src: &'a str) -> &'a str {
    let text = |n: Node| &src[n.start()..n.end()];
    loop {
        ty = unstar(ty);
        if ty.ty() == b"generic_type" {
            if let Some(base) = ty.field(b"type") {
                ty = base;
                continue;
            }
        }
        break;
    }
    if matches!(ty.ty(), b"type_identifier" | b"identifier") {
        text(ty)
    } else {
        ""
    }
}

/// Extract the bare type name of a method declaration's receiver (`*S` -> `"S"`).
fn recv_type_name<'a>(func: Node, src: &'a str) -> &'a str {
    let Some(recv) = func.field(b"receiver") else {
        return "";
    };
    let Some(param) = recv
        .children()
        .into_iter()
        .find(|n| n.ty() == b"parameter_declaration")
    else {
        return "";
    };
    param
        .field(b"type")
        .map_or("", |ty| bare_type_name(ty, src))
}

/// Extract a syntactic receiver type name from an expression (`T{}`, `&T{}`, `(*T)(x)`).
fn expr_type_name<'a>(expr: Node, src: &'a str) -> &'a str {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut expr = unparen(expr);
    if expr.ty() == b"unary_expression" {
        if expr.field(b"operator").is_some_and(|op| text(op) == "&") {
            if let Some(inner) = expr.field(b"operand") {
                expr = unparen(inner);
            }
        }
    }
    match expr.ty() {
        b"composite_literal" => expr.field(b"type").map_or("", |ty| bare_type_name(ty, src)),
        b"type_conversion_expression" => {
            expr.field(b"type").map_or("", |ty| bare_type_name(ty, src))
        }
        b"call_expression" => {
            if call_args(expr).len() == 1 {
                if let Some(fun) = expr.field(b"function") {
                    if fun.ty() == b"parenthesized_expression" {
                        return bare_type_name(fun, src);
                    }
                }
            }
            ""
        }
        _ => "",
    }
}

/// Recognize a framework root constructor call or composite literal.
/// Returns `Some((framework, mountable))`.
pub(super) fn constructor_framework(
    expr: Node,
    src: &str,
    imports: &HashMap<&str, &'static str>,
    is_shadowed: impl Fn(&str) -> bool,
) -> Option<(&'static str, bool)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut expr = unparen(expr);
    if expr.ty() == b"unary_expression" {
        if let Some(op) = expr.field(b"operator") {
            if text(op) == "&" {
                if let Some(inner) = expr.field(b"operand") {
                    expr = unparen(inner);
                }
            }
        }
    }
    match expr.ty() {
        b"composite_literal" => {
            let ty = expr.field(b"type")?;
            let fw = type_framework(ty, src, imports)?;
            Some((fw, matches!(fw, "http" | "chi" | "fiber")))
        }
        b"call_expression" => {
            let fun = unparen(expr.field(b"function")?);
            match fun.ty() {
                b"selector_expression" => {
                    let (Some(pkg), Some(sel)) = (fun.field(b"operand"), fun.field(b"field"))
                    else {
                        return None;
                    };
                    if pkg.ty() != b"identifier" || is_shadowed(text(pkg)) {
                        return None;
                    }
                    let fw = framework_of(text(pkg), imports);
                    match (fw, text(sel)) {
                        ("echo", "New" | "NewWithConfig") => Some(("echo", false)),
                        ("gin", "New" | "Default") => Some(("gin", false)),
                        ("http", "NewServeMux") => Some(("http", true)),
                        ("mux", "NewRouter") => Some(("mux", false)),
                        ("httprouter", "New") => Some(("httprouter", false)),
                        ("chi", "NewRouter" | "NewMux") => Some(("chi", true)),
                        ("fiber", "New") => Some(("fiber", true)),
                        _ => None,
                    }
                }
                b"identifier" if text(fun) == "new" && !is_shadowed("new") => {
                    let args = call_args(expr);
                    if args.len() != 1 {
                        return None;
                    }
                    let fw = type_framework(args[0], src, imports)?;
                    if matches!(fw, "http" | "mux" | "httprouter") {
                        Some((fw, fw == "http"))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn call_args(call: Node) -> Vec<Node> {
    call.field(b"arguments")
        .map(|a| {
            a.children()
                .into_iter()
                .filter(|n| n.ty() != b"comment")
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn has_ellipsis(call: Node) -> bool {
    call.field(b"arguments")
        .is_some_and(|a| a.children().iter().any(|n| n.ty() == b"variadic_argument"))
}

pub(super) fn has_short_define(node: Node) -> bool {
    node.all_children().iter().any(|c| c.ty() == b":=")
}

pub(super) fn param_nodes<'a>(param_decl: Node, src: &'a str) -> Vec<(&'a str, usize)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let Some(t) = param_decl.field(b"type") else {
        return Vec::new();
    };
    param_decl
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"identifier" && n.start() < t.start())
        .map(|n| (text(n), n.start()))
        .collect()
}

fn func_param_slots<'a>(params: Node, src: &'a str) -> Vec<Option<&'a str>> {
    let mut slots = Vec::new();
    for p in params.children() {
        if p.ty() == b"parameter_declaration" {
            let nodes = param_nodes(p, src);
            if nodes.is_empty() {
                slots.push(None);
            } else {
                for (n, _) in nodes {
                    slots.push(if n == "_" { None } else { Some(n) });
                }
            }
        } else if p.ty() == b"variadic_parameter_declaration" {
            slots.push(None);
        }
    }
    slots
}

/// If `sel` is a selector chain whose root base is a plain identifier
/// satisfying `is_local_declared`, and whose outermost field is a known
/// router field, return `(field_name, framework)`.
pub(super) fn field_router<'a>(
    node: Node,
    src: &'a str,
    router_fields: &HashMap<&'a str, &'static str>,
    is_local_declared: impl Fn(&str) -> bool,
) -> Option<(&'a str, &'static str)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let sel = unparen(node);
    if sel.ty() != b"selector_expression" {
        return None;
    }
    let field = text(sel.field(b"field")?);
    let &fw = router_fields.get(field)?;
    let mut base = unparen(sel.field(b"operand")?);
    while base.ty() == b"selector_expression" {
        let Some(inner) = base.field(b"operand") else {
            return None;
        };
        base = unparen(inner);
    }
    if base.ty() != b"identifier" || !is_local_declared(text(base)) {
        return None;
    }
    Some((field, fw))
}

fn compute_router_fields<'a>(
    root: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    budget: &mut usize,
) -> Option<(
    HashMap<&'a str, &'static str>,
    HashMap<&'a str, &'static str>,
)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut fields: HashMap<&'a str, &'static str> = HashMap::new();
    let mut excluded: HashSet<&'a str> = HashSet::new();
    let mut embedded: HashMap<&'a str, &'static str> = HashMap::new();
    let mut embedded_excluded: HashSet<&'a str> = HashSet::new();
    let note = |fields: &mut HashMap<&'a str, &'static str>,
                excluded: &mut HashSet<&'a str>,
                name: &'a str,
                fw: &'static str| {
        if name == "_" || excluded.contains(name) {
            return;
        }
        if let Some(&prev) = fields.get(name) {
            if prev != fw {
                excluded.insert(name);
            }
        } else {
            fields.insert(name, fw);
        }
    };
    let value_fw = |expr: Node| -> (Option<&'static str>, bool) {
        if let Some((fw, _)) = constructor_framework(expr, src, imports, |_| false) {
            return (Some(fw), true);
        }
        let mut expr = unparen(expr);
        if expr.ty() == b"unary_expression" {
            if let Some(op) = expr.field(b"operator") {
                if text(op) == "&" {
                    if let Some(inner) = expr.field(b"operand") {
                        expr = unparen(inner);
                    }
                }
            }
        }
        if expr.ty() == b"call_expression" {
            if let Some(fun) = expr.field(b"function").map(unparen) {
                if fun.ty() == b"selector_expression" {
                    if let Some(sel) = fun.field(b"field") {
                        if matches!(
                            text(sel),
                            "Group"
                                | "Route"
                                | "Subrouter"
                                | "PathPrefix"
                                | "Host"
                                | "Mount"
                                | "StripPrefix"
                        ) {
                            return (None, false);
                        }
                    }
                }
            }
        }
        (None, true)
    };
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if !charge(budget, 1) {
            return None;
        }
        match n.ty() {
            b"type_spec" => {
                if let (Some(name), Some(ty)) = (n.field(b"name"), n.field(b"type")) {
                    if ty.ty() == b"struct_type" {
                        let type_name = text(name);
                        for child in ty.children() {
                            if child.ty() != b"field_declaration_list" {
                                continue;
                            }
                            for f in child.children() {
                                if f.ty() != b"field_declaration" {
                                    continue;
                                }
                                let has_name =
                                    f.children().iter().any(|c| c.ty() == b"field_identifier");
                                if !has_name {
                                    if let Some(fw) = f
                                        .field(b"type")
                                        .and_then(|t| type_framework(t, src, imports))
                                    {
                                        note(&mut embedded, &mut embedded_excluded, type_name, fw);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            b"struct_type" => {
                for child in n.children() {
                    if child.ty() == b"field_declaration_list" {
                        for f in child.children() {
                            if f.ty() != b"field_declaration" {
                                continue;
                            }
                            let fw = f
                                .field(b"type")
                                .and_then(|t| type_framework(t, src, imports));
                            for name in f
                                .children()
                                .into_iter()
                                .filter(|c| c.ty() == b"field_identifier")
                            {
                                match fw {
                                    Some(fw) => note(&mut fields, &mut excluded, text(name), fw),
                                    None => {
                                        excluded.insert(text(name));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            b"assignment_statement" => {
                let lhs = n.field(b"left").map(list_items).unwrap_or_default();
                let rhs = n.field(b"right").map(list_items).unwrap_or_default();
                if lhs.len() != rhs.len() {
                    for l in lhs {
                        let l = unparen(l);
                        if l.ty() == b"selector_expression" {
                            if let Some(sel) = l.field(b"field") {
                                excluded.insert(text(sel));
                            }
                        }
                    }
                } else {
                    for (l, r) in lhs.into_iter().zip(rhs) {
                        let l = unparen(l);
                        if l.ty() != b"selector_expression" {
                            continue;
                        }
                        let Some(sel) = l.field(b"field") else {
                            continue;
                        };
                        let (fw, neutral) = value_fw(r);
                        if !neutral {
                            excluded.insert(text(sel));
                        } else if let Some(fw) = fw {
                            note(&mut fields, &mut excluded, text(sel), fw);
                        }
                    }
                }
            }
            b"keyed_element" => {
                let parts = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() != b"comment")
                    .collect::<Vec<_>>();
                if let (Some(&key), Some(&val)) = (parts.first(), parts.last()) {
                    if parts.len() >= 2 {
                        let key_node = key
                            .children()
                            .into_iter()
                            .find(|c| c.ty() != b"comment")
                            .unwrap_or(key);
                        if matches!(key_node.ty(), b"identifier" | b"field_identifier") {
                            let val_node = val
                                .children()
                                .into_iter()
                                .find(|c| c.ty() != b"comment")
                                .filter(|_| val.ty() == b"literal_element")
                                .unwrap_or(val);
                            let (fw, neutral) = value_fw(val_node);
                            if !neutral {
                                excluded.insert(text(key_node));
                            } else if let Some(fw) = fw {
                                note(&mut fields, &mut excluded, text(key_node), fw);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        stack.extend(n.children());
    }
    for name in excluded {
        fields.remove(name);
    }
    for name in embedded_excluded {
        embedded.remove(name);
    }
    Some((fields, embedded))
}

pub(super) fn list_items(node: Node) -> Vec<Node> {
    if node.ty() == b"expression_list" {
        node.children()
            .into_iter()
            .filter(|c| c.ty() != b"comment")
            .collect()
    } else {
        vec![node]
    }
}

pub(super) fn spec_name_nodes<'a>(spec: Node, src: &'a str) -> Vec<(&'a str, usize)> {
    let text = |n: Node| &src[n.start()..n.end()];
    let value_start = spec.field(b"value").map_or(spec.end(), |v| v.start());
    let type_start = spec.field(b"type").map_or(value_start, |t| t.start());
    spec.children()
        .into_iter()
        .filter(|n| n.ty() == b"identifier" && n.start() < type_start && n.start() < value_start)
        .map(|n| (text(n), n.start()))
        .collect()
}

pub(super) fn eval_go_string(
    node: Node,
    src: &str,
    locals: &[(&str, usize, Option<String>)],
    pkg_consts: &HashMap<&str, String>,
) -> Option<String> {
    eval_go_string_depth(node, src, locals, pkg_consts, 0)
}

const MAX_GO_STRING_BYTES: usize = 2048;

fn eval_go_string_depth(
    node: Node,
    src: &str,
    locals: &[(&str, usize, Option<String>)],
    pkg_consts: &HashMap<&str, String>,
    depth: usize,
) -> Option<String> {
    if depth > 32 {
        return None;
    }
    let text = |n: Node| &src[n.start()..n.end()];
    let node = unparen(node);
    match node.ty() {
        b"interpreted_string_literal" | b"raw_string_literal" => {
            unquote_go_string(text(node)).filter(|s| s.len() <= MAX_GO_STRING_BYTES)
        }
        b"binary_expression" => {
            let op = node.field(b"operator")?;
            if text(op) != "+" {
                return None;
            }
            let (Some(left), Some(right)) = (node.field(b"left"), node.field(b"right")) else {
                return None;
            };
            let mut l = eval_go_string_depth(left, src, locals, pkg_consts, depth + 1)?;
            let r = eval_go_string_depth(right, src, locals, pkg_consts, depth + 1)?;
            if l.len().saturating_add(r.len()) > MAX_GO_STRING_BYTES {
                return None;
            }
            l.push_str(&r);
            Some(l)
        }
        b"identifier" => {
            let name = text(node);
            if let Some((_, _, val)) = locals.iter().rev().find(|(n, _, _)| *n == name) {
                return val.clone();
            }
            pkg_consts.get(name).cloned()
        }
        _ => None,
    }
}

fn collect_pkg_decls<'a>(
    root: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    budget: &mut usize,
) -> Option<(
    HashMap<&'a str, String>,
    Vec<PkgRouter<'a>>,
    HashSet<&'a str>,
)> {
    let mut const_specs: Vec<(&'a str, Node)> = Vec::new();
    let mut var_specs: Vec<(&'a str, Node)> = Vec::new();
    let mut written_vars: HashSet<&'a str> = HashSet::new();
    let mut pkg_routers: Vec<PkgRouter<'a>> = Vec::new();
    let mut pkg_vars: HashSet<&'a str> = HashSet::new();

    for decl in root.children() {
        if !charge(budget, 1) {
            return None;
        }
        match decl.ty() {
            b"const_declaration" => {
                for spec in decl_specs(decl, b"const_spec", b"const_spec_list") {
                    let names = spec_name_nodes(spec, src);
                    let vals = spec.field(b"value").map(list_items).unwrap_or_default();
                    if names.len() == vals.len() {
                        for ((n, _), v) in names.into_iter().zip(vals) {
                            if n != "_" {
                                const_specs.push((n, v));
                            }
                        }
                    }
                }
            }
            b"var_declaration" => {
                for spec in decl_specs(decl, b"var_spec", b"var_spec_list") {
                    let names = spec_name_nodes(spec, src);
                    for &(n, _) in &names {
                        if n != "_" {
                            pkg_vars.insert(n);
                        }
                    }
                    if let Some(ty) = spec.field(b"type") {
                        if let Some((fw, unplaced)) = param_root_type(ty, src, imports) {
                            for &(n, decl_start) in &names {
                                if n != "_" {
                                    pkg_routers.push(PkgRouter {
                                        name: n,
                                        decl_start,
                                        fw,
                                        unplaced,
                                    });
                                }
                            }
                        }
                    }
                    let vals = spec.field(b"value").map(list_items).unwrap_or_default();
                    if names.len() == vals.len() {
                        for ((n, decl_start), v) in names.into_iter().zip(vals) {
                            if n != "_" {
                                var_specs.push((n, v));
                                if let Some((fw, _)) =
                                    constructor_framework(v, src, imports, |_| false)
                                {
                                    pkg_routers.push(PkgRouter {
                                        name: n,
                                        decl_start,
                                        fw,
                                        unplaced: false,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            b"function_declaration" | b"method_declaration" => {
                if !collect_written_pkg_vars(decl, src, &mut written_vars, budget) {
                    return None;
                }
            }
            _ => {}
        }
    }

    for &(_, val_node) in &var_specs {
        if !collect_written_pkg_vars(val_node, src, &mut written_vars, budget) {
            return None;
        }
    }

    let mut values: HashMap<&'a str, String> = HashMap::new();
    let mut dup_names: HashSet<&'a str> = HashSet::new();
    let mut seen_names: HashSet<&'a str> = HashSet::new();
    for &(n, _) in const_specs.iter().chain(var_specs.iter()) {
        if !seen_names.insert(n) {
            dup_names.insert(n);
        }
    }

    let candidates: Vec<(&'a str, Node)> = const_specs
        .into_iter()
        .chain(
            var_specs
                .into_iter()
                .filter(|(n, _)| !written_vars.contains(n)),
        )
        .filter(|(n, _)| !dup_names.contains(n))
        .collect();

    loop {
        let mut changed = false;
        for &(name, val_node) in &candidates {
            if !charge(budget, 1) {
                return None;
            }
            if let Some(v) = eval_go_string(val_node, src, &[], &values) {
                if !v.is_empty() && values.get(name) != Some(&v) {
                    values.insert(name, v);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    Some((values, pkg_routers, pkg_vars))
}

/// Walk a function/method body (or package var initializer) recording
/// identifiers written or addressed when not shadowed by a local binding.
fn collect_written_pkg_vars<'a>(
    root: Node,
    src: &'a str,
    written: &mut HashSet<&'a str>,
    budget: &mut usize,
) -> bool {
    let text = |n: Node| &src[n.start()..n.end()];
    enum Action<'a> {
        Visit(Node, usize),
        Bind(&'a str, usize),
    }
    let mut locals: Vec<(&'a str, usize)> = Vec::new();
    let mut stack = vec![Action::Visit(root, root.end())];
    while let Some(action) = stack.pop() {
        if !charge(budget, 1) {
            return false;
        }
        match action {
            Action::Bind(name, end) => {
                if name != "_" {
                    locals.push((name, end));
                }
            }
            Action::Visit(n, mut end) => {
                while locals.last().is_some_and(|(_, e)| *e <= n.start()) {
                    locals.pop();
                }
                if is_scope_node(n.ty()) {
                    end = n.end();
                }
                if let Some((is_def, names, rhs)) = scope_decl_nodes(n, src) {
                    for (name, _) in names {
                        if is_def {
                            stack.push(Action::Bind(name, end));
                        } else if !locals.iter().any(|(l, _)| *l == name) {
                            written.insert(name);
                        }
                    }
                    if let Some(r) = rhs {
                        stack.push(Action::Visit(r, end));
                        continue;
                    }
                } else {
                    match n.ty() {
                        b"assignment_statement" => {
                            if let Some(left) = n.field(b"left") {
                                for item in list_items(left) {
                                    let item = unparen(item);
                                    if item.ty() == b"identifier" {
                                        let name = text(item);
                                        if !locals.iter().any(|(l, _)| *l == name) {
                                            written.insert(name);
                                        }
                                    }
                                }
                            }
                        }
                        b"inc_dec_statement" => {
                            if let Some(op) =
                                n.children().into_iter().find(|c| c.ty() != b"comment")
                            {
                                let op = unparen(op);
                                if op.ty() == b"identifier" {
                                    let name = text(op);
                                    if !locals.iter().any(|(l, _)| *l == name) {
                                        written.insert(name);
                                    }
                                }
                            }
                        }
                        b"unary_expression" => {
                            if let (Some(op), Some(operand)) =
                                (n.field(b"operator"), n.field(b"operand"))
                            {
                                if text(op) == "&" {
                                    let operand = unparen(operand);
                                    if operand.ty() == b"identifier" {
                                        let name = text(operand);
                                        if !locals.iter().any(|(l, _)| *l == name) {
                                            written.insert(name);
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                stack.extend(
                    n.children()
                        .into_iter()
                        .rev()
                        .map(|c| Action::Visit(c, end)),
                );
            }
        }
    }
    true
}

fn two_arg_strip_prefix_handler(
    call: Node,
    src: &str,
    imports: &HashMap<&str, &'static str>,
    is_shadowed: impl Fn(&str) -> bool,
) -> Option<Node> {
    let text = |n: Node| &src[n.start()..n.end()];
    let fun = unparen(call.field(b"function")?);
    if fun.ty() != b"selector_expression" {
        return None;
    }
    let (Some(pkg), Some(sel)) = (fun.field(b"operand"), fun.field(b"field")) else {
        return None;
    };
    if text(sel) != "StripPrefix"
        || pkg.ty() != b"identifier"
        || is_shadowed(text(pkg))
        || framework_of(text(pkg), imports) != "http"
    {
        return None;
    }
    let args = call_args(call);
    (args.len() == 2).then(|| args[1])
}

fn one_arg_strip_prefix(call: Node, src: &str, is_shadowed: impl Fn(&str) -> bool) -> bool {
    let text = |n: Node| &src[n.start()..n.end()];
    if has_ellipsis(call) {
        return false;
    }
    let args = call_args(call);
    if args.len() != 1 {
        return false;
    }
    let Some(fun) = call.field(b"function").map(unparen) else {
        return false;
    };
    if fun.ty() != b"selector_expression" {
        return false;
    }
    let (Some(pkg), Some(sel)) = (fun.field(b"operand"), fun.field(b"field")) else {
        return false;
    };
    text(sel) == "StripPrefix" && pkg.ty() == b"identifier" && !is_shadowed(text(pkg))
}

#[derive(Default)]
struct StripHelpers<'a> {
    fn_params: HashMap<&'a str, Vec<bool>>,
    method_params: HashMap<FnKey<'a>, Vec<bool>>,
    fn_factories: HashSet<&'a str>,
    method_factories: HashSet<FnKey<'a>>,
}

impl<'a> StripHelpers<'a> {
    fn callee_mask(
        &self,
        call: Node,
        src: &'a str,
        is_local: impl Fn(&str) -> bool,
        recv_type_of: impl Fn(Node) -> &'a str,
    ) -> Option<Vec<bool>> {
        let text = |n: Node| &src[n.start()..n.end()];
        let fun = unparen(call.field(b"function")?);
        match fun.ty() {
            b"identifier" => (!is_local(text(fun)))
                .then(|| self.fn_params.get(text(fun)).cloned())
                .flatten(),
            b"selector_expression" => {
                let (Some(recv), Some(sel)) = (fun.field(b"operand"), fun.field(b"field")) else {
                    return None;
                };
                let recv = unparen(recv);
                if recv.ty() == b"identifier" && !is_local(text(recv)) {
                    return None;
                }
                let sel_name = text(sel);
                let known_ty = recv_type_of(recv);
                if !known_ty.is_empty() {
                    return self.method_params.get(&(known_ty, sel_name)).cloned();
                }
                let mut merged: Vec<bool> = Vec::new();
                for (&(_, m), mask) in &self.method_params {
                    if m != sel_name {
                        continue;
                    }
                    if merged.len() < mask.len() {
                        merged.resize(mask.len(), false);
                    }
                    for (i, &b) in mask.iter().enumerate() {
                        merged[i] |= b;
                    }
                }
                (!merged.is_empty()).then_some(merged)
            }
            _ => None,
        }
    }
}

fn stripped_params<'a>(
    params: &[Option<&'a str>],
    body: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    helpers: &StripHelpers<'a>,
    budget: &mut usize,
) -> Option<Vec<bool>> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut stripped = vec![false; params.len()];
    if !params.iter().any(Option::is_some) {
        return Some(stripped);
    }

    let mut locals: Vec<(&'a str, usize, Option<usize>, &'a str)> = params
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.map(|name| (name, body.end(), Some(i), "")))
        .collect();

    let lookup_param = |locals: &[(&'a str, usize, Option<usize>, &'a str)], name: &str| {
        locals
            .iter()
            .rev()
            .find(|(l, _, _, _)| *l == name)
            .and_then(|(_, _, slot, _)| *slot)
    };
    let is_shadowed_by_local = |locals: &[(&'a str, usize, Option<usize>, &'a str)], name: &str| {
        locals
            .iter()
            .rev()
            .find(|(l, _, _, _)| *l == name)
            .is_some_and(|(_, _, slot, _)| slot.is_none())
    };
    let mark_in = |arg: Node,
                   base_locals: &[(&'a str, usize, Option<usize>, &'a str)],
                   stripped: &mut [bool],
                   budget: &mut usize|
     -> bool {
        let mut inner_locals: Vec<(&'a str, usize, Option<usize>, &'a str)> = base_locals.to_vec();
        let mut s = vec![(arg, arg.end())];
        while let Some((n, mut end)) = s.pop() {
            if !charge(budget, 1) {
                return false;
            }
            while inner_locals
                .last()
                .is_some_and(|(_, e, _, _)| *e <= n.start())
            {
                inner_locals.pop();
            }
            if is_scope_node(n.ty()) {
                end = n.end();
            }
            if let Some((true, names, _)) = scope_decl_nodes(n, src) {
                for (name, _) in names {
                    inner_locals.push((name, end, None, ""));
                }
            } else if n.ty() == b"identifier" {
                if let Some(slot) = lookup_param(&inner_locals, text(n)) {
                    stripped[slot] = true;
                }
            }
            s.extend(n.children().into_iter().rev().map(|c| (c, end)));
        }
        true
    };

    enum Action<'a> {
        Visit(Node, usize),
        Bind(&'a str, usize, Option<usize>, &'a str),
    }
    let mut stack = vec![Action::Visit(body, body.end())];
    while let Some(action) = stack.pop() {
        if !charge(budget, 1) {
            return None;
        }
        match action {
            Action::Bind(name, end, slot, ty) => {
                if name != "_" {
                    locals.push((name, end, slot, ty));
                }
            }
            Action::Visit(n, mut end) => {
                while locals.last().is_some_and(|(_, e, _, _)| *e <= n.start()) {
                    locals.pop();
                }
                if is_scope_node(n.ty()) {
                    end = n.end();
                }
                if let Some((is_def, names, rhs)) = scope_decl_nodes(n, src) {
                    if is_def {
                        let rhs_items = rhs.map(list_items).unwrap_or_default();
                        let decl_ty = (n.ty() == b"var_spec")
                            .then(|| n.field(b"type"))
                            .flatten()
                            .map_or("", |t| bare_type_name(t, src));
                        for (i, (name, _)) in names.iter().enumerate() {
                            let rhs_i = (matches!(n.ty(), b"short_var_declaration" | b"var_spec")
                                && names.len() == rhs_items.len())
                            .then(|| rhs_items.get(i).copied())
                            .flatten()
                            .map(unparen);
                            let slot = rhs_i
                                .filter(|r| r.ty() == b"identifier")
                                .and_then(|r| lookup_param(&locals, text(r)));
                            let ty = if !decl_ty.is_empty() {
                                decl_ty
                            } else {
                                rhs_i.map_or("", |r| expr_type_name(r, src))
                            };
                            stack.push(Action::Bind(name, end, slot, ty));
                        }
                        if let Some(r) = rhs {
                            stack.push(Action::Visit(r, end));
                            continue;
                        }
                    }
                } else if n.ty() == b"call_expression" {
                    let is_shadowed = |name: &str| is_shadowed_by_local(&locals, name);
                    let is_local = |name: &str| locals.iter().any(|(l, _, _, _)| *l == name);
                    let recv_type_of = |recv: Node| {
                        if recv.ty() == b"identifier" {
                            locals
                                .iter()
                                .rev()
                                .find(|(l, _, _, _)| *l == text(recv))
                                .map_or("", |(_, _, _, ty)| *ty)
                        } else {
                            expr_type_name(recv, src)
                        }
                    };
                    if let Some(handler) =
                        two_arg_strip_prefix_handler(n, src, imports, is_shadowed)
                    {
                        if !mark_in(handler, &locals, &mut stripped, budget) {
                            return None;
                        }
                    } else if let Some(mask) = helpers.callee_mask(n, src, is_local, recv_type_of) {
                        let args = call_args(n);
                        for (i, &strips) in mask.iter().enumerate() {
                            if strips && i < args.len() {
                                if !mark_in(args[i], &locals, &mut stripped, budget) {
                                    return None;
                                }
                            }
                        }
                    }
                }
                stack.extend(
                    n.children()
                        .into_iter()
                        .rev()
                        .map(|c| Action::Visit(c, end)),
                );
            }
        }
    }
    Some(stripped)
}

fn func_lit_strips<'a>(
    lit: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    helpers: &StripHelpers<'a>,
    budget: &mut usize,
) -> Option<bool> {
    let (Some(params), Some(body)) = (lit.field(b"parameters"), lit.field(b"body")) else {
        return Some(false);
    };
    let slots = func_param_slots(params, src);
    Some(
        stripped_params(&slots, body, src, imports, helpers, budget)?
            .into_iter()
            .any(|b| b),
    )
}

/// True if `body` directly returns a stripping `func_literal`.
fn returns_stripping_closure<'a>(
    body: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    helpers: &StripHelpers<'a>,
    budget: &mut usize,
) -> Option<bool> {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if !charge(budget, 1) {
            return None;
        }
        if n.ty() == b"func_literal" {
            continue;
        }
        if n.ty() == b"return_statement" {
            for child in n.children() {
                for item in list_items(child) {
                    let item = unparen(item);
                    if item.ty() == b"func_literal"
                        && func_lit_strips(item, src, imports, helpers, budget)?
                    {
                        return Some(true);
                    }
                }
            }
            continue;
        }
        stack.extend(n.children());
    }
    Some(false)
}

fn compute_strip_helpers<'a>(
    root: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    budget: &mut usize,
) -> Option<StripHelpers<'a>> {
    if !src.contains("StripPrefix") {
        return Some(StripHelpers::default());
    }
    let text = |n: Node| &src[n.start()..n.end()];
    let mut funcs: Vec<(bool, &'a str, &'a str, Vec<Option<&'a str>>, Node)> = Vec::new();
    for decl in root.children() {
        if !matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
            continue;
        }
        let is_method = decl.ty() == b"method_declaration";
        let recv_ty = if is_method {
            recv_type_name(decl, src)
        } else {
            ""
        };
        let (Some(name), Some(params), Some(body)) = (
            decl.field(b"name"),
            decl.field(b"parameters"),
            decl.field(b"body"),
        ) else {
            continue;
        };
        funcs.push((
            is_method,
            recv_ty,
            text(name),
            func_param_slots(params, src),
            body,
        ));
    }

    let mut helpers = StripHelpers::default();
    loop {
        let mut changed = false;
        for &(is_method, recv_ty, name, ref slots, body) in &funcs {
            let next = stripped_params(slots, body, src, imports, &helpers, budget)?;
            if next.iter().any(|&b| b) {
                let entry = if is_method {
                    helpers.method_params.entry((recv_ty, name)).or_default()
                } else {
                    helpers.fn_params.entry(name).or_default()
                };
                if entry.len() < next.len() {
                    entry.resize(next.len(), false);
                }
                for (i, &b) in next.iter().enumerate() {
                    if b && !entry[i] {
                        entry[i] = true;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    for &(is_method, recv_ty, name, _, body) in &funcs {
        if returns_stripping_closure(body, src, imports, &helpers, budget)? {
            if is_method {
                helpers.method_factories.insert((recv_ty, name));
            } else {
                helpers.fn_factories.insert(name);
            }
        }
    }
    Some(helpers)
}

#[derive(Clone, Copy)]
struct LexBinding<'a> {
    decl_start: usize,
    fn_depth: usize,
    end: usize,
    field_alias: Option<&'a str>,
    type_name: &'a str,
}

/// Evaluate whether an expression node can carry `strip_prefix` middleware.
fn expr_may_strip<'a>(
    expr: Node,
    src: &'a str,
    locals: &[(&'a str, LexBinding<'a>)],
    may_strip_decls: &HashSet<usize>,
    imports: &HashMap<&'a str, &'static str>,
    helpers: &StripHelpers<'a>,
    budget: &mut usize,
) -> Option<bool> {
    let text = |n: Node| &src[n.start()..n.end()];
    let expr = unparen(expr);
    let is_shadowed = |name: &str| locals.iter().any(|(n, _)| *n == name);
    Some(match expr.ty() {
        b"func_literal" => func_lit_strips(expr, src, imports, helpers, budget)?,
        b"call_expression" => {
            if one_arg_strip_prefix(expr, src, is_shadowed) {
                return Some(true);
            }
            if let Some(fun) = expr.field(b"function").map(unparen) {
                match fun.ty() {
                    b"identifier" => {
                        if !is_shadowed(text(fun)) && helpers.fn_factories.contains(text(fun)) {
                            return Some(true);
                        }
                    }
                    b"selector_expression" => {
                        if let (Some(recv), Some(sel)) =
                            (fun.field(b"operand"), fun.field(b"field"))
                        {
                            let recv = unparen(recv);
                            if recv.ty() != b"identifier" || is_shadowed(text(recv)) {
                                let known_ty = if recv.ty() == b"identifier" {
                                    locals
                                        .iter()
                                        .rev()
                                        .find(|(n, _)| *n == text(recv))
                                        .map_or("", |(_, b)| b.type_name)
                                } else {
                                    expr_type_name(recv, src)
                                };
                                let sel_name = text(sel);
                                let matched = if !known_ty.is_empty() {
                                    helpers.method_factories.contains(&(known_ty, sel_name))
                                } else {
                                    helpers.method_factories.iter().any(|&(_, m)| m == sel_name)
                                };
                                if matched {
                                    return Some(true);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            false
        }
        b"identifier" => {
            let name = text(expr);
            if let Some((_, b)) = locals.iter().rev().find(|(n, _)| *n == name) {
                may_strip_decls.contains(&b.decl_start)
            } else {
                helpers
                    .fn_params
                    .get(name)
                    .is_some_and(|mask| mask.iter().any(|&b| b))
            }
        }
        _ => false,
    })
}

/// Walk a function/method AST to collect closure rewrites, address-of escapes,
/// and middleware `Use(strip)` suppressions (including aliases of struct-field routers).
fn analyze_fn_bindings<'a>(
    func: Node,
    src: &'a str,
    imports: &HashMap<&'a str, &'static str>,
    router_fields: &HashMap<&'a str, &'static str>,
    pkg_vars: &HashSet<&'a str>,
    helpers: &StripHelpers<'a>,
    out_rewritten: &mut HashSet<usize>,
    out_hidden: &mut HashSet<usize>,
    out_hidden_fields: &mut HashSet<&'a str>,
    budget: &mut usize,
) -> bool {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut locals: Vec<(&'a str, LexBinding<'a>)> = Vec::new();
    let mut may_strip: HashSet<usize> = HashSet::new();
    let mut mw_edges: Vec<(usize, usize)> = Vec::new();
    let mut use_edges: Vec<(Option<usize>, Option<&'a str>, usize)> = Vec::new();

    enum Action<'a> {
        Visit(Node, usize, usize),
        Bind(&'a str, LexBinding<'a>),
    }

    let mut stack = vec![Action::Visit(func, func.end(), 0)];
    while let Some(action) = stack.pop() {
        if !charge(budget, 1) {
            return false;
        }
        match action {
            Action::Bind(name, binding) => {
                if name != "_" {
                    locals.push((name, binding));
                }
            }
            Action::Visit(n, mut end, mut fn_depth) => {
                while locals.last().is_some_and(|(_, b)| b.end <= n.start()) {
                    locals.pop();
                }
                if n.ty() == b"func_literal" {
                    end = n.end();
                    fn_depth += 1;
                } else if is_scope_node(n.ty()) {
                    end = n.end();
                }

                let lookup = |locals: &[(&'a str, LexBinding<'a>)], name: &str| {
                    locals
                        .iter()
                        .rev()
                        .find(|(l, _)| *l == name)
                        .map(|(_, b)| *b)
                };

                if let Some((is_def, names, rhs)) = scope_decl_nodes(n, src) {
                    let is_init_decl = matches!(n.ty(), b"short_var_declaration" | b"var_spec");
                    let rhs_items = rhs.map(list_items).unwrap_or_default();
                    for (i, (name, decl_start)) in names.iter().enumerate() {
                        if !is_def {
                            if let Some(b) = lookup(&locals, name) {
                                if b.fn_depth < fn_depth {
                                    out_rewritten.insert(b.decl_start);
                                }
                            }
                            continue;
                        }
                        let mut field_alias = None;
                        let mut type_name =
                            (matches!(n.ty(), b"var_spec" | b"parameter_declaration"))
                                .then(|| n.field(b"type"))
                                .flatten()
                                .map_or("", |t| bare_type_name(t, src));
                        if is_init_decl {
                            if let Some(&r) =
                                rhs_items.get(i).filter(|_| names.len() == rhs_items.len())
                            {
                                let r_u = unparen(r);
                                let Some(strips) = expr_may_strip(
                                    r_u, src, &locals, &may_strip, imports, helpers, budget,
                                ) else {
                                    return false;
                                };
                                if strips {
                                    may_strip.insert(*decl_start);
                                }
                                if type_name.is_empty() {
                                    type_name = expr_type_name(r_u, src);
                                }
                                if r_u.ty() == b"identifier" {
                                    if let Some(src_b) = lookup(&locals, text(r_u)) {
                                        mw_edges.push((src_b.decl_start, *decl_start));
                                        field_alias = src_b.field_alias;
                                        if type_name.is_empty() {
                                            type_name = src_b.type_name;
                                        }
                                    }
                                } else if r_u.ty() == b"selector_expression" {
                                    let is_declared = |id: &str| {
                                        lookup(&locals, id).is_some() || pkg_vars.contains(id)
                                    };
                                    field_alias =
                                        field_router(r_u, src, router_fields, is_declared)
                                            .map(|(f, _)| f);
                                }
                            }
                        }
                        stack.push(Action::Bind(
                            name,
                            LexBinding {
                                decl_start: *decl_start,
                                fn_depth,
                                end,
                                field_alias,
                                type_name,
                            },
                        ));
                    }
                    if let Some(r) = rhs {
                        stack.push(Action::Visit(r, end, fn_depth));
                        continue;
                    }
                } else {
                    match n.ty() {
                        b"assignment_statement" => {
                            let lhs = n.field(b"left").map(list_items).unwrap_or_default();
                            let rhs = n.field(b"right").map(list_items).unwrap_or_default();
                            for (i, item) in lhs.iter().enumerate() {
                                let item = unparen(*item);
                                if item.ty() == b"identifier" {
                                    let name = text(item);
                                    if let Some(b) = lookup(&locals, name) {
                                        if b.fn_depth < fn_depth {
                                            out_rewritten.insert(b.decl_start);
                                        }
                                        if let Some(&r) =
                                            rhs.get(i).filter(|_| lhs.len() == rhs.len())
                                        {
                                            let r_u = unparen(r);
                                            let Some(strips) = expr_may_strip(
                                                r_u, src, &locals, &may_strip, imports, helpers,
                                                budget,
                                            ) else {
                                                return false;
                                            };
                                            if strips {
                                                may_strip.insert(b.decl_start);
                                            }
                                            if r_u.ty() == b"identifier" {
                                                if let Some(src_b) = lookup(&locals, text(r_u)) {
                                                    mw_edges.push((src_b.decl_start, b.decl_start));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        b"unary_expression" => {
                            if let (Some(op), Some(operand)) =
                                (n.field(b"operator"), n.field(b"operand"))
                            {
                                if text(op) == "&" {
                                    let operand = unparen(operand);
                                    if operand.ty() == b"identifier" {
                                        if let Some(b) = lookup(&locals, text(operand)) {
                                            if b.fn_depth < fn_depth {
                                                out_rewritten.insert(b.decl_start);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        b"call_expression" => {
                            if let Some(fun) = n.field(b"function").map(unparen) {
                                if fun.ty() == b"selector_expression" {
                                    if let (Some(recv), Some(sel)) =
                                        (fun.field(b"operand"), fun.field(b"field"))
                                    {
                                        if text(sel) == "Use" {
                                            let recv = unparen(recv);
                                            let is_declared = |name: &str| {
                                                lookup(&locals, name).is_some()
                                                    || pkg_vars.contains(name)
                                            };
                                            let direct_field =
                                                field_router(recv, src, router_fields, is_declared)
                                                    .map(|(f, _)| f);
                                            let (target_local, alias_field) =
                                                if recv.ty() == b"identifier" {
                                                    lookup(&locals, text(recv))
                                                        .map_or((None, None), |b| {
                                                            (Some(b.decl_start), b.field_alias)
                                                        })
                                                } else {
                                                    (None, None)
                                                };
                                            let target_field = direct_field.or(alias_field);
                                            for arg in call_args(n) {
                                                let arg_u = unparen(arg);
                                                let Some(strips) = expr_may_strip(
                                                    arg_u, src, &locals, &may_strip, imports,
                                                    helpers, budget,
                                                ) else {
                                                    return false;
                                                };
                                                if strips {
                                                    if let Some(f) = target_field {
                                                        out_hidden_fields.insert(f);
                                                    }
                                                    if let Some(k) = target_local {
                                                        out_hidden.insert(k);
                                                    }
                                                }
                                                if arg_u.ty() == b"identifier" {
                                                    if let Some(mw_b) = lookup(&locals, text(arg_u))
                                                    {
                                                        use_edges.push((
                                                            target_local,
                                                            target_field,
                                                            mw_b.decl_start,
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                stack.extend(
                    n.children()
                        .into_iter()
                        .rev()
                        .map(|c| Action::Visit(c, end, fn_depth)),
                );
            }
        }
    }

    let mut adj: HashMap<usize, Vec<usize>> = HashMap::new();
    for (from, to) in mw_edges {
        adj.entry(from).or_default().push(to);
    }
    let mut todo: Vec<usize> = may_strip.iter().copied().collect();
    while let Some(from) = todo.pop() {
        if !charge(budget, 1) {
            return false;
        }
        if let Some(nexts) = adj.get(&from) {
            for &to in nexts {
                if may_strip.insert(to) {
                    todo.push(to);
                }
            }
        }
    }
    for (target_local, target_field, mw_decl) in use_edges {
        if may_strip.contains(&mw_decl) {
            if let Some(f) = target_field {
                out_hidden_fields.insert(f);
            }
            if let Some(k) = target_local {
                out_hidden.insert(k);
            }
        }
    }
    true
}

impl<'a> Placements<'a> {
    pub fn mounted_path(&self, mut decl_start: usize) -> Option<String> {
        let mut path = String::new();
        let mut seen = HashSet::new();
        while let Some((parent, prefix)) = self.mounts.get(&decl_start) {
            if !seen.insert(decl_start)
                || self.hidden.contains(&decl_start)
                || prefix.len() + path.len() > 2048
            {
                return None;
            }
            path = crate::edges::routes::join(prefix, &path);
            decl_start = *parent;
        }
        (!self.hidden.contains(&decl_start)).then_some(path)
    }

    /// Returns `None` when the shared step `budget` is exhausted.
    pub fn collect(root: Node, src: &'a str, budget: &mut usize) -> Option<Self> {
        let mut result = Self::default();
        let text = |n: Node| &src[n.start()..n.end()];
        result.imports = go_imports(root, src);
        let (router_fields, embedded_routers) =
            compute_router_fields(root, src, &result.imports, budget)?;
        result.router_fields = router_fields;
        result.embedded_routers = embedded_routers;
        let (pkg_consts, pkg_routers, pkg_vars) =
            collect_pkg_decls(root, src, &result.imports, budget)?;
        result.pkg_consts = pkg_consts;
        result.pkg_routers = pkg_routers;
        result.pkg_vars = pkg_vars;
        let helpers = compute_strip_helpers(root, src, &result.imports, budget)?;

        let mut parameters: HashMap<(FnKey<'a>, usize), (usize, bool)> = HashMap::new();
        let mut method_param_targets: HashMap<&'a str, Vec<(&'a str, usize, usize)>> =
            HashMap::new();
        let functions = root.children();
        for f in &functions {
            if !matches!(f.ty(), b"function_declaration" | b"method_declaration") {
                continue;
            }
            let is_method = f.ty() == b"method_declaration";
            let recv_ty = if is_method {
                recv_type_name(*f, src)
            } else {
                ""
            };
            let (Some(name), Some(params)) = (f.field(b"name"), f.field(b"parameters")) else {
                continue;
            };
            let fn_key = (recv_ty, text(name));
            let mut slot = 0;
            for param in params
                .children()
                .into_iter()
                .filter(|n| n.ty() == b"parameter_declaration")
            {
                if let Some(t) = param.field(b"type") {
                    let nodes = param_nodes(param, src);
                    if let Some((_fw, unplaced)) = param_root_type(t, src, &result.imports) {
                        for (i, &(_p, decl_start)) in nodes.iter().enumerate() {
                            parameters.insert((fn_key, slot + i), (decl_start, unplaced));
                            if is_method {
                                method_param_targets.entry(text(name)).or_default().push((
                                    recv_ty,
                                    slot + i,
                                    decl_start,
                                ));
                            }
                            if unplaced {
                                result.unplaced_params.insert(decl_start);
                            }
                        }
                    }
                    slot += nodes.len().max(1);
                }
            }
        }

        let mut forwarded: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut sources: HashMap<usize, usize> = HashMap::new();
        let mut aliases: HashMap<usize, Vec<usize>> = HashMap::new();

        for f in functions {
            if !matches!(f.ty(), b"function_declaration" | b"method_declaration") {
                continue;
            }

            if !analyze_fn_bindings(
                f,
                src,
                &result.imports,
                &result.router_fields,
                &result.pkg_vars,
                &helpers,
                &mut result.rewritten_decls,
                &mut result.hidden,
                &mut result.hidden_fields,
                budget,
            ) {
                return None;
            }

            let mut locals: Vec<(&'a str, usize, Option<String>, usize, &'a str)> = Vec::new();
            let mut mountable_decls: HashSet<usize> = HashSet::new();
            enum PAction<'a> {
                Visit(Node, usize),
                Bind(&'a str, usize, Option<String>, usize, &'a str),
            }
            let lookup_local = |locals: &[(&'a str, usize, Option<String>, usize, &'a str)],
                                name: &str| {
                locals
                    .iter()
                    .rev()
                    .find(|(l, _, _, _, _)| *l == name)
                    .map(|(_, _, _, ds, ty)| (*ds, *ty))
            };
            let eval_locals = |locals: &[(&'a str, usize, Option<String>, usize, &'a str)]| {
                locals
                    .iter()
                    .map(|(n, e, v, _, _)| (*n, *e, v.clone()))
                    .collect::<Vec<_>>()
            };

            let mut stack = vec![PAction::Visit(f, f.end())];
            while let Some(action) = stack.pop() {
                if !charge(budget, 1) {
                    return None;
                }
                match action {
                    PAction::Bind(name, end, val, ds, ty) => {
                        if name != "_" {
                            locals.push((name, end, val, ds, ty));
                        }
                    }
                    PAction::Visit(n, mut end) => {
                        while locals.last().is_some_and(|(_, e, _, _, _)| *e <= n.start()) {
                            locals.pop();
                        }
                        if is_scope_node(n.ty()) {
                            end = n.end();
                        }
                        if let Some((is_def, names, rhs)) = scope_decl_nodes(n, src) {
                            if is_def {
                                let rhs_items = rhs.map(list_items).unwrap_or_default();
                                let el = (n.ty() == b"const_spec").then(|| eval_locals(&locals));
                                let decl_ty = (n.ty() == b"parameter_declaration"
                                    || n.ty() == b"var_spec")
                                    .then(|| {
                                        n.field(b"type").map_or("", |t| bare_type_name(t, src))
                                    })
                                    .unwrap_or("");
                                for (i, (lname, lds)) in names.iter().enumerate() {
                                    let mut val = None;
                                    let mut bound_ty = decl_ty;
                                    if matches!(n.ty(), b"short_var_declaration" | b"var_spec") {
                                        if let Some(&r) = rhs_items
                                            .get(i)
                                            .filter(|_| names.len() == rhs_items.len())
                                        {
                                            let r_u = unparen(r);
                                            if bound_ty.is_empty() {
                                                bound_ty = expr_type_name(r_u, src);
                                            }
                                            let is_local = |pkg: &str| {
                                                locals.iter().any(|(l, _, _, _, _)| *l == pkg)
                                            };
                                            if let Some((_fw, mountable)) = constructor_framework(
                                                r_u,
                                                src,
                                                &result.imports,
                                                is_local,
                                            ) {
                                                if mountable {
                                                    mountable_decls.insert(*lds);
                                                }
                                            } else if r_u.ty() == b"identifier" {
                                                if let Some((rds, rty)) =
                                                    lookup_local(&locals, text(r_u))
                                                {
                                                    if bound_ty.is_empty() {
                                                        bound_ty = rty;
                                                    }
                                                    aliases.entry(rds).or_default().push(*lds);
                                                    aliases.entry(*lds).or_default().push(rds);
                                                    if mountable_decls.contains(&rds) {
                                                        mountable_decls.insert(*lds);
                                                    }
                                                    if let Some(&field) =
                                                        result.field_alias_decls.get(&rds)
                                                    {
                                                        result
                                                            .field_alias_decls
                                                            .insert(*lds, field);
                                                    }
                                                }
                                            } else if r_u.ty() == b"selector_expression" {
                                                let is_declared = |name: &str| {
                                                    is_local(name) || result.pkg_vars.contains(name)
                                                };
                                                if let Some((field, _fw)) = field_router(
                                                    r_u,
                                                    src,
                                                    &result.router_fields,
                                                    is_declared,
                                                ) {
                                                    result.field_alias_decls.insert(*lds, field);
                                                }
                                            }
                                        }
                                    } else if let Some(ref el) = el {
                                        val = rhs_items
                                            .get(i)
                                            .filter(|_| names.len() == rhs_items.len())
                                            .and_then(|v| {
                                                eval_go_string(*v, src, el, &result.pkg_consts)
                                            });
                                    }
                                    stack.push(PAction::Bind(lname, end, val, *lds, bound_ty));
                                }
                                if let Some(r) = rhs {
                                    stack.push(PAction::Visit(r, end));
                                    continue;
                                }
                            }
                        } else {
                            match n.ty() {
                                b"return_statement" => {
                                    for child in n.children() {
                                        for item in list_items(child) {
                                            let item = unparen(item);
                                            if item.ty() == b"identifier" {
                                                if let Some((ds, _)) =
                                                    lookup_local(&locals, text(item))
                                                {
                                                    if mountable_decls.contains(&ds) {
                                                        result.hidden.insert(ds);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                b"composite_literal" => {
                                    if let Some(ty) = n.field(b"type").map(unstar) {
                                        if ty.ty() == b"qualified_type" {
                                            if let (Some(pkg), Some(tname)) =
                                                (ty.field(b"package"), ty.field(b"name"))
                                            {
                                                if framework_of(text(pkg), &result.imports)
                                                    == "http"
                                                    && text(tname) == "Server"
                                                {
                                                    if let Some(body) = n.field(b"body") {
                                                        for elt in body.children() {
                                                            if elt.ty() != b"keyed_element" {
                                                                continue;
                                                            }
                                                            let parts = elt
                                                                .children()
                                                                .into_iter()
                                                                .filter(|c| c.ty() != b"comment")
                                                                .collect::<Vec<_>>();
                                                            if let (Some(&k), Some(&v)) =
                                                                (parts.first(), parts.last())
                                                            {
                                                                let kn = k
                                                                    .children()
                                                                    .into_iter()
                                                                    .find(|c| c.ty() != b"comment")
                                                                    .unwrap_or(k);
                                                                let vn = v
                                                                    .children()
                                                                    .into_iter()
                                                                    .find(|c| c.ty() != b"comment")
                                                                    .filter(|_| {
                                                                        v.ty() == b"literal_element"
                                                                    })
                                                                    .unwrap_or(v);
                                                                let vn = unparen(vn);
                                                                if text(kn) == "Handler"
                                                                    && vn.ty() == b"identifier"
                                                                {
                                                                    if let Some((ds, _)) =
                                                                        lookup_local(
                                                                            &locals,
                                                                            text(vn),
                                                                        )
                                                                    {
                                                                        result.served.insert(ds);
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                b"call_expression" => {
                                    let (Some(fun_node), Some(_)) =
                                        (n.field(b"function"), n.field(b"arguments"))
                                    else {
                                        stack.extend(
                                            n.children()
                                                .into_iter()
                                                .rev()
                                                .map(|c| PAction::Visit(c, end)),
                                        );
                                        continue;
                                    };
                                    let fun_u = unparen(fun_node);
                                    let args = call_args(n);
                                    let is_local =
                                        |id: &str| locals.iter().any(|(l, _, _, _, _)| *l == id);
                                    if let Some(handler) = two_arg_strip_prefix_handler(
                                        n,
                                        src,
                                        &result.imports,
                                        is_local,
                                    ) {
                                        if !result.hide_wrapped(handler, src, &locals, budget) {
                                            return None;
                                        }
                                    } else if let Some((recv, sel)) = (fun_u.ty()
                                        == b"selector_expression")
                                        .then(|| (fun_u.field(b"operand"), fun_u.field(b"field")))
                                        .and_then(|(a, b)| Some((a?, b?)))
                                    {
                                        let recv_u = unparen(recv);
                                        let method = text(sel);
                                        let fw_recv = (recv_u.ty() == b"identifier"
                                            && !is_local(text(recv_u)))
                                        .then(|| framework_of(text(recv_u), &result.imports))
                                        .unwrap_or("");
                                        if (fw_recv == "http"
                                            && matches!(
                                                method,
                                                "ListenAndServe"
                                                    | "ListenAndServeTLS"
                                                    | "Serve"
                                                    | "ServeTLS"
                                            ))
                                            || (fw_recv == "httptest"
                                                && matches!(
                                                    method,
                                                    "NewServer"
                                                        | "NewTLSServer"
                                                        | "NewUnstartedServer"
                                                ))
                                        {
                                            if let Some(&target) = args.last() {
                                                let target = unparen(target);
                                                if target.ty() == b"identifier" {
                                                    if let Some((ds, _)) =
                                                        lookup_local(&locals, text(target))
                                                    {
                                                        result.served.insert(ds);
                                                    }
                                                }
                                            }
                                        } else if matches!(
                                            method,
                                            "Listen"
                                                | "ListenTLS"
                                                | "ListenMutualTLS"
                                                | "Listener"
                                                | "Test"
                                                | "Run"
                                                | "RunTLS"
                                                | "RunUnix"
                                                | "RunListener"
                                                | "Start"
                                                | "StartTLS"
                                                | "StartAutoTLS"
                                                | "StartServer"
                                                | "ServeHTTP"
                                        ) && recv_u.ty() == b"identifier"
                                        {
                                            if let Some((ds, _)) =
                                                lookup_local(&locals, text(recv_u))
                                            {
                                                result.served.insert(ds);
                                            }
                                        } else if method == "Mount" && args.len() == 2 {
                                            let target = unparen(args[1]);
                                            if target.ty() == b"identifier"
                                                && recv_u.ty() == b"identifier"
                                            {
                                                if let (Some((tds, _)), Some((rds, _))) = (
                                                    lookup_local(&locals, text(target)),
                                                    lookup_local(&locals, text(recv_u)),
                                                ) {
                                                    let el = eval_locals(&locals);
                                                    let prefix = eval_go_string(
                                                        args[0],
                                                        src,
                                                        &el,
                                                        &result.pkg_consts,
                                                    );
                                                    if let Some(prefix) =
                                                        prefix.filter(|v| v.starts_with('/'))
                                                    {
                                                        let mount = (rds, prefix);
                                                        if result
                                                            .mounts
                                                            .insert(tds, mount.clone())
                                                            .is_some_and(|prev| prev != mount)
                                                        {
                                                            result.hidden.insert(tds);
                                                        }
                                                    } else {
                                                        result.hidden.insert(tds);
                                                    }
                                                }
                                            } else if !result
                                                .hide_wrapped(target, src, &locals, budget)
                                            {
                                                return None;
                                            }
                                        }
                                    }
                                    let recv_type_of = |recv: Node| {
                                        if recv.ty() == b"identifier" {
                                            lookup_local(&locals, text(recv))
                                                .map_or("", |(_, ty)| ty)
                                        } else {
                                            expr_type_name(recv, src)
                                        }
                                    };
                                    if let Some(mask) =
                                        helpers.callee_mask(n, src, is_local, recv_type_of)
                                    {
                                        for (i, &strips) in mask.iter().enumerate() {
                                            if strips && i < args.len() {
                                                if !result
                                                    .hide_wrapped(args[i], src, &locals, budget)
                                                {
                                                    return None;
                                                }
                                            }
                                        }
                                    }
                                    if !parameters.is_empty() {
                                        if fun_u.ty() == b"identifier" {
                                            let fn_key = ("", text(fun_u));
                                            for (i, arg) in args.iter().enumerate() {
                                                let Some(&(dest, _)) = parameters.get(&(fn_key, i))
                                                else {
                                                    continue;
                                                };
                                                let arg_u = unparen(*arg);
                                                if let Some((from, _)) = (arg_u.ty()
                                                    == b"identifier")
                                                    .then(|| lookup_local(&locals, text(arg_u)))
                                                    .flatten()
                                                {
                                                    if sources
                                                        .insert(dest, from)
                                                        .is_some_and(|prev| prev != from)
                                                    {
                                                        result.hidden.insert(dest);
                                                    }
                                                    forwarded.entry(from).or_default().push(dest);
                                                } else {
                                                    result.hidden.insert(dest);
                                                }
                                            }
                                        } else if fun_u.ty() == b"selector_expression" {
                                            if let (Some(recv), Some(sel)) =
                                                (fun_u.field(b"operand"), fun_u.field(b"field"))
                                            {
                                                let recv_u = unparen(recv);
                                                let is_pkg_call = recv_u.ty() == b"identifier"
                                                    && !is_local(text(recv_u));
                                                if !is_pkg_call {
                                                    let known_ty = if recv_u.ty() == b"identifier" {
                                                        lookup_local(&locals, text(recv_u))
                                                            .map_or("", |(_, ty)| ty)
                                                    } else {
                                                        expr_type_name(recv_u, src)
                                                    };
                                                    if let Some(targets) =
                                                        method_param_targets.get(text(sel))
                                                    {
                                                        for &(rty, slot, dest) in targets {
                                                            if !known_ty.is_empty()
                                                                && !rty.is_empty()
                                                                && rty != known_ty
                                                            {
                                                                continue;
                                                            }
                                                            let Some(&arg) = args.get(slot) else {
                                                                continue;
                                                            };
                                                            let arg_u = unparen(arg);
                                                            if let Some((from, _)) = (arg_u.ty()
                                                                == b"identifier")
                                                                .then(|| {
                                                                    lookup_local(
                                                                        &locals,
                                                                        text(arg_u),
                                                                    )
                                                                })
                                                                .flatten()
                                                            {
                                                                if sources
                                                                    .insert(dest, from)
                                                                    .is_some_and(|prev| {
                                                                        prev != from
                                                                    })
                                                                {
                                                                    result.hidden.insert(dest);
                                                                }
                                                                forwarded
                                                                    .entry(from)
                                                                    .or_default()
                                                                    .push(dest);
                                                            } else {
                                                                result.hidden.insert(dest);
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        stack.extend(
                            n.children()
                                .into_iter()
                                .rev()
                                .map(|c| PAction::Visit(c, end)),
                        );
                    }
                }
            }
        }

        for (_key, (dest, unplaced)) in parameters {
            if !unplaced && !sources.contains_key(&dest) {
                result.served.insert(dest);
            }
        }
        let mut hidden_todo: Vec<usize> = result.hidden.iter().copied().collect();
        while let Some(from) = hidden_todo.pop() {
            if !charge(budget, 1) {
                return None;
            }
            if let Some(&field) = result.field_alias_decls.get(&from) {
                result.hidden_fields.insert(field);
            }
            if let Some(next) = aliases.get(&from) {
                hidden_todo.extend(next.iter().copied().filter(|b| result.hidden.insert(*b)));
            }
        }
        let mut mount_todo: Vec<(usize, (usize, String))> =
            result.mounts.iter().map(|(k, v)| (*k, v.clone())).collect();
        while let Some((from, mount)) = mount_todo.pop() {
            if !charge(budget, 1) {
                return None;
            }
            if let Some(nexts) = aliases.get(&from) {
                for &next in nexts {
                    if !result.mounts.contains_key(&next) {
                        result.mounts.insert(next, mount.clone());
                        mount_todo.push((next, mount.clone()));
                    }
                }
            }
        }
        for set in [&mut result.served, &mut result.hidden] {
            let mut todo = set.iter().copied().collect::<Vec<_>>();
            while let Some(from) = todo.pop() {
                if !charge(budget, 1) {
                    return None;
                }
                if let Some(next) = forwarded.get(&from) {
                    todo.extend(next.iter().copied().filter(|b| set.insert(*b)));
                }
            }
        }
        // Propagate hidden from forwarded parameters back to field aliases.
        for &ds in &result.hidden {
            if let Some(&field) = result.field_alias_decls.get(&ds) {
                result.hidden_fields.insert(field);
            }
        }
        Some(result)
    }

    fn hide_wrapped(
        &mut self,
        target: Node,
        src: &'a str,
        outer_locals: &[(&'a str, usize, Option<String>, usize, &'a str)],
        budget: &mut usize,
    ) -> bool {
        let text = |n: Node| &src[n.start()..n.end()];
        let is_outer_declared = |id: &str| {
            outer_locals.iter().any(|(l, _, _, _, _)| *l == id) || self.pkg_vars.contains(id)
        };
        let lookup_outer = |id: &str| {
            outer_locals
                .iter()
                .rev()
                .find(|(l, _, _, _, _)| *l == id)
                .map(|(_, _, _, ds, _)| *ds)
        };
        let mut stack = vec![(target, target.end())];
        let mut locals: Vec<(&'a str, usize)> = Vec::new();
        while let Some((n, mut end)) = stack.pop() {
            if !charge(budget, 1) {
                return false;
            }
            while locals.last().is_some_and(|(_, e)| *e <= n.start()) {
                locals.pop();
            }
            if is_scope_node(n.ty()) {
                end = n.end();
            }
            if let Some((true, names, _)) = scope_decl_nodes(n, src) {
                for (name, _) in names {
                    locals.push((name, end));
                }
            } else if n.ty() == b"selector_expression" {
                if let Some((field, _fw)) =
                    field_router(n, src, &self.router_fields, is_outer_declared)
                {
                    self.hidden_fields.insert(field);
                }
            } else if n.ty() == b"identifier" {
                let key = text(n);
                if !locals
                    .iter()
                    .any(|&(local, until)| local == key && n.start() < until)
                {
                    if let Some(ds) = lookup_outer(key) {
                        self.hidden.insert(ds);
                        if let Some(&field) = self.field_alias_decls.get(&ds) {
                            self.hidden_fields.insert(field);
                        }
                    }
                }
            }
            stack.extend(n.children().into_iter().rev().map(|child| (child, end)));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn resolve_source(content: String) -> (Registered, Vec<Relation>) {
        let mut f = File {
            path: "routes.go".into(),
            language: "Go".into(),
            content: content.into_bytes(),
            ..Default::default()
        };
        f.symbols = crate::symbols::records("local/unit", &f, crate::parse(&f).entities);
        let mut rows = vec![];
        let reg = resolve(
            &Inventory {
                files: vec![f],
                ..Default::default()
            },
            &mut |r| rows.push(r),
        );
        (reg, rows)
    }

    #[test]
    fn chi_mount_uses_only_visible_direct_prefixes() {
        for target in ["api", "wrap(api)", "api.With(auth)"] {
            let (reg, rows) = resolve_source(format!(
                r#"package example
import "github.com/go-chi/chi/v5"
func handler() {{}}
func register() {{
 root := chi.NewRouter()
 api := chi.NewRouter()
 api.Get("/child", handler)
 root.Mount("/api", {target})
 root.Get("/healthy", handler)
}}"#
            ));
            assert!(reg.failures.is_empty());
            let mut paths = rows.iter().map(|r| r.to_id.as_str());
            if target == "api" {
                assert_eq!(paths.next(), Some("external:route:/api/child"));
            }
            assert_eq!(paths.next(), Some("external:route:/healthy"));
            assert_eq!(paths.next(), None);
        }
    }

    #[test]
    fn forwarding_preserves_served_or_opaque_placement() {
        let source = r#"package example
import "net/http"
func handler(w http.ResponseWriter, r *http.Request) {}
func register(mux *http.ServeMux) { mux.HandleFunc("/child", handler) }
func forward(m *http.ServeMux) { register(m) }
func serve() { root := http.NewServeMux(); forward(root); "#;
        let (reg, rows) =
            resolve_source(format!(r#"{source}http.ListenAndServe(":8080",root) }}"#));
        assert!(reg.failures.is_empty());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].warning_codes.is_empty());
        let (_, rows) = resolve_source(format!(
            r#"{source}http.Handle("/", http.StripPrefix("/api",root)) }}"#
        ));
        assert!(!rows.iter().any(|r| r.to_id == "external:route:/child"));
    }

    #[test]
    fn malformed_file_masks_unsafe_routes_and_reports_failure() {
        let source = r#"package example
import "net/http"
func handler(w http.ResponseWriter, r *http.Request) {}
func register(mux *http.ServeMux) {
 mux.HandleFunc("/child", handler)
 mux.HandleFunc("/inline", func() {})
 g := e.Group("/api")
 g.GET("/group",handler)
}
func bad(
"#;
        let (reg, rows) = resolve_source(source.to_owned());
        assert_eq!(reg.masks["routes.go"], [(0, source.len())]);
        assert_eq!(reg.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/child");
    }

    #[test]
    fn closure_middleware_mutation_and_shadow() {
        let (_, rows) = resolve_source(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	use := func() { r.Use(mw) }
	mw = middleware.StripPrefix("/api")
	use()
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
"#
            .to_owned(),
        );
        assert!(rows.is_empty(), "got {rows:?}");
        let (_, rows) = resolve_source(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.StripPrefix("/outer")
	use := func() {
		mw := middleware.Recoverer
		r.Use(mw)
	}
	_ = mw
	use()
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
"#
            .to_owned(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/x");
    }

    #[test]
    fn range_and_select_short_define_shadow_const() {
        let (_, rows) = resolve_source(
            r#"package p
import "github.com/gin-gonic/gin"
const prefix = "/v1"
func xH() {}
func a(r *gin.Engine, xs []string) { for _, prefix := range xs { r.Group(prefix).GET("/x", xH) } }
func b(r *gin.Engine, ch chan string) { select { case prefix := <-ch: r.Group(prefix).GET("/x", xH) } }
"#
            .to_owned(),
        );
        assert!(
            rows.is_empty(),
            "range/select shadowed const leaked: {rows:?}"
        );
    }

    #[test]
    fn range_short_define_keeps_pkg_var_and_outer_group() {
        let (_, rows) = resolve_source(
            r#"package p
import "github.com/gin-gonic/gin"
var prefix = "/v1"
func xH() {}
func a(r *gin.Engine, xs []string) {
	for _, prefix := range xs { _ = prefix }
	r.Group(prefix).GET("/x", xH)
}
"#
            .to_owned(),
        );
        assert_eq!(rows.len(), 1, "range shadow invalidated pkg var: {rows:?}");
        assert_eq!(rows[0].to_id, "external:route:/v1/x");

        let (_, rows) = resolve_source(
            r#"package p
import "github.com/gin-gonic/gin"
func ok() {}
func a(root *gin.Engine, xs []string) {
	g := root.Group("/api")
	func() { for _, g := range xs { _ = g } }()
	g.GET("/ok", ok)
}
"#
            .to_owned(),
        );
        assert_eq!(rows.len(), 1, "range shadow rewrote outer group: {rows:?}");
        assert_eq!(rows[0].to_id, "external:route:/api/ok");
    }

    #[test]
    fn type_switch_short_define_shadows_const() {
        let (_, rows) = resolve_source(
            r#"package p
import "github.com/gin-gonic/gin"
const prefix = "/v1"
func xH() {}
func a(r *gin.Engine, v any) {
	switch prefix := v.(type) {
	case string:
		r.Group(prefix).GET("/x", xH)
	}
}
"#
            .to_owned(),
        );
        assert!(
            rows.is_empty(),
            "type_switch shadowed const leaked: {rows:?}"
        );
    }

    #[test]
    fn init_rhs_sees_package_var_mutation() {
        let (_, rows) = resolve_source(
            r#"package p
import "github.com/gin-gonic/gin"
var prefix = "/v1"
func xH() {}
func init() {
	prefix := func() string { prefix = "/v2"; return prefix }()
	_ = prefix
}
func reg(r *gin.Engine) { r.Group(prefix).GET("/x", xH) }
"#
            .to_owned(),
        );
        assert!(rows.is_empty(), "reassigned pkg var leaked: {rows:?}");
    }

    #[test]
    fn field_alias_stripprefix_and_use_hide_field() {
        let (_, rows) = resolve_source(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type S struct { router *chi.Mux }
func xH() {}
func (s *S) setup() {
	r := s.router
	r.Use(func(next http.Handler) http.Handler { return http.StripPrefix("/api", next) })
}
func (s *S) routes() { s.router.Get("/x", xH) }
"#
            .to_owned(),
        );
        assert!(
            rows.is_empty(),
            "aliased field Use(StripPrefix) leaked: {rows:?}"
        );

        let (_, rows) = resolve_source(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type S struct { router *chi.Mux }
func xH() {}
func (s *S) setup() {
	r := s.router
	http.Handle("/api/", http.StripPrefix("/api", r))
}
func (s *S) routes() { s.router.Get("/x", xH) }
"#
            .to_owned(),
        );
        assert!(
            !rows.iter().any(|r| r.to_id == "external:route:/x"),
            "aliased field StripPrefix leaked: {rows:?}"
        );
    }

    #[test]
    fn method_param_forwarding_respects_receiver_type() {
        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
type S struct{}
func xH() {}
func (s *S) reg(m *http.ServeMux) { m.HandleFunc("/x", xH) }
func main() {
	s := &S{}
	m := http.NewServeMux()
	s.reg(m)
	http.Handle("/", http.StripPrefix("/api", m))
}
"#
            .to_owned(),
        );
        assert!(!rows.iter().any(|r| r.to_id == "external:route:/x"));
        assert!(rows.iter().any(|r| r.to_id == "external:route:/"));

        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
type A struct{}
type B struct{}
func aH() {}
func bH() {}
func (A) reg(m *http.ServeMux) { m.HandleFunc("/a", aH) }
func (B) reg(m *http.ServeMux) { m.HandleFunc("/b", bH) }
func main() {
	first := http.NewServeMux()
	second := http.NewServeMux()
	A{}.reg(first)
	B{}.reg(second)
	http.ListenAndServe(":1", first)
	http.ListenAndServe(":2", second)
}
"#
            .to_owned(),
        );
        assert!(
            rows.iter().any(|r| r.to_id == "external:route:/a"),
            "got {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.to_id == "external:route:/b"),
            "got {rows:?}"
        );
    }

    #[test]
    fn aliased_local_servemux_keeps_routes() {
        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
func ok() {}
func main() {
	m := http.NewServeMux()
	a := m
	a.HandleFunc("/ok", ok)
	http.ListenAndServe(":1", m)
}
"#
            .to_owned(),
        );
        assert_eq!(rows.len(), 1, "aliased ServeMux dropped: {rows:?}");
        assert_eq!(rows[0].to_id, "external:route:/ok");
    }

    #[test]
    fn strip_helper_scoping_and_package_checks() {
        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
type S struct{}
func ok() {}
func (s *S) Wrap(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
func reg(m *http.ServeMux) {
	other.Wrap(m)
	m.HandleFunc("/ok", ok)
}
"#
            .to_owned(),
        );
        assert_eq!(
            rows.len(),
            1,
            "unrelated pkg Wrap suppressed route: {rows:?}"
        );

        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
func ok() {}
func reg(m *http.ServeMux) {
	m.Handle("/static/", http.StripPrefix("/static", http.HandlerFunc(func(m http.ResponseWriter, r *http.Request) {})))
	m.HandleFunc("/ok", ok)
}
"#
            .to_owned(),
        );
        assert!(rows.iter().any(|r| r.to_id == "external:route:/ok"));

        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
func ok() {}
func main() {
	m := http.NewServeMux()
	_ = custom.StripPrefix("/prefix", m)
	m.HandleFunc("/ok", ok)
	http.ListenAndServe(":1", m)
}
"#
            .to_owned(),
        );
        assert_eq!(
            rows.len(),
            1,
            "custom.StripPrefix suppressed route: {rows:?}"
        );
    }

    #[test]
    fn unused_closure_and_shadowed_alias_or_return_keep_routes() {
        let (_, rows) = resolve_source(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func ok() {}
func makeMW() func(http.Handler) http.Handler {
	_ = func(next http.Handler) http.Handler { return http.StripPrefix("/unused", next) }
	return func(next http.Handler) http.Handler { return next }
}
func main() {
	r := chi.NewRouter()
	r.Use(makeMW())
	r.Get("/ok", ok)
	http.ListenAndServe(":1", r)
}
"#
            .to_owned(),
        );
        assert_eq!(rows.len(), 1, "dead closure made strip factory: {rows:?}");

        let (_, rows) = resolve_source(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func ok() {}
func strip(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func main() {
	r := chi.NewRouter()
	r.Get("/ok", ok)
	if true {
		r := chi.NewRouter()
		s := r
		s.Use(strip)
	}
	http.ListenAndServe(":1", r)
}
"#
            .to_owned(),
        );
        assert_eq!(
            rows.len(),
            1,
            "inner shadowed alias hid outer router: {rows:?}"
        );

        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
func ok() {}
func main() {
	m := http.NewServeMux()
	m.HandleFunc("/ok", ok)
	_ = func() int { m := 1; return m }
	http.ListenAndServe(":1", m)
}
"#
            .to_owned(),
        );
        assert_eq!(
            rows.len(),
            1,
            "inner shadowed return hid outer ServeMux: {rows:?}"
        );
    }

    #[test]
    fn strip_helper_tracks_local_copy_and_deep_chains() {
        let mut src = String::from(
            r#"package p
import "net/http"
func users() {}
func h0(h http.Handler) http.Handler { next := h; return http.StripPrefix("/api", next) }
"#,
        );
        for i in 1..=10 {
            src.push_str(&format!(
                "func h{i}(h http.Handler) http.Handler {{ return h{}(h) }}\n",
                i - 1
            ));
        }
        src.push_str(
            r#"func main() {
	m := http.NewServeMux()
	m.HandleFunc("/users", users)
	http.ListenAndServe(":1", h10(m))
}
"#,
        );
        let (_, rows) = resolve_source(src);
        assert!(
            rows.is_empty(),
            "deep/copied strip helper chain leaked: {rows:?}"
        );
    }

    #[test]
    fn grouped_var_block_const_and_unicode_escape() {
        let (_, rows) = resolve_source(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
var (
	path = "/caf\u00e9"
)
func h() {}
func main() {
	r := chi.NewRouter()
	r.Get(path, h)
	http.ListenAndServe(":1", r)
}
"#
            .to_owned(),
        );
        assert_eq!(
            rows.len(),
            1,
            "grouped var / unicode escape dropped: {rows:?}"
        );
        assert_eq!(rows[0].to_id, "external:route:/café");
    }

    #[test]
    fn typed_and_constructed_var_routers_keep_routes() {
        let (_, rows) = resolve_source(
            r#"package p
import (
	"github.com/gin-gonic/gin"
	"github.com/labstack/echo/v4"
	"github.com/go-chi/chi/v5"
)
var pe *echo.Echo
func h() {}
func reg() {
	var le *gin.Engine
	le.GET("/le", h)
	pe.GET("/pe", h)
	var r = chi.NewRouter()
	r.Get("/cr", h)
}
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        for want in [
            "external:route:/le",
            "external:route:/pe",
            "external:route:/cr",
        ] {
            assert!(ids.contains(&want), "missing {want} in {ids:?}");
        }
    }

    #[test]
    fn local_closure_shadows_pkg_strip_helper() {
        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
func wrap(h http.Handler) http.Handler {
	return http.StripPrefix("/api", h)
}
func okH(w http.ResponseWriter, r *http.Request) {}
func setup() {
	wrap := func(h http.Handler) http.Handler { return h }
	m := http.NewServeMux()
	m.HandleFunc("/ok", okH)
	http.ListenAndServe(":80", wrap(m))
}
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert!(
            ids.contains(&"external:route:/ok"),
            "missing /ok in {ids:?}"
        );
    }

    #[test]
    fn pkg_const_concat_cap_prevents_blowup() {
        let mut src = String::from(
            "package p\nimport \"github.com/go-chi/chi/v5\"\nconst ok = \"/ok\"\nconst a0 = \"/xxxxxxx\"\n",
        );
        for i in 1..=40 {
            src.push_str(&format!("const a{i} = a{} + a{}\n", i - 1, i - 1));
        }
        src.push_str("func h() {}\nfunc reg() {\n\tr := chi.NewRouter()\n\tr.Get(ok, h)\n\tr.Get(a40, h)\n}\n");
        let (_, rows) = resolve_source(src);
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/ok"]);
    }

    #[test]
    fn embedded_router_receiver_keeps_route() {
        let (_, rows) = resolve_source(
            r#"package p
import "github.com/gin-gonic/gin"
type Router struct { *gin.Engine }
func h() {}
func (r *Router) register() {
	r.GET("/x", h)
}
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/x"]);
    }

    #[test]
    fn non_router_receiver_emits_no_route() {
        let (_, rows) = resolve_source(
            r#"package p
import "github.com/gin-gonic/gin"
var c = gin.Default()
type Client struct { name string }
func h() {}
func (c *Client) load() {
	c.Get("/key", h)
}
"#
            .to_owned(),
        );
        assert!(rows.is_empty(), "expected no routes, got {rows:?}");
    }

    #[test]
    fn qualified_non_root_param_shadows_pkg_router() {
        let (_, rows) = resolve_source(
            r#"package p
import "github.com/gin-gonic/gin"
var router = gin.Default()
func h() {}
func reg(router *gin.RouterGroup) {
	router.GET("/users", h)
	g := router.Group("/sub")
	g.GET("/items", h)
}
"#
            .to_owned(),
        );
        assert!(rows.is_empty(), "expected no routes, got {rows:?}");
    }

    #[test]
    fn var_spec_non_router_shadows_and_alias_keeps_mount() {
        let (_, rows) = resolve_source(
            r#"package p
import (
	"github.com/gin-gonic/gin"
	"github.com/go-chi/chi/v5"
	"example.com/other"
)
var r = gin.Default()
func setup() any { return nil }
func h() {}
func reg() {
	var r = setup()
	r.GET("/bad1", h)
	var r2 *other.T
	r2.GET("/bad2", h)
	{
		var r *other.T
		r.GET("/bad3", h)
	}
	root := chi.NewRouter()
	api := chi.NewRouter()
	api.Get("/ok", h)
	var alias = api
	root.Mount("/v1", alias)
	alias.Get("/mounted", h)
}
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        for bad in [
            "external:route:/bad1",
            "external:route:/bad2",
            "external:route:/bad3",
        ] {
            assert!(!ids.contains(&bad), "unexpected {bad} in {ids:?}");
        }
        assert!(
            ids.contains(&"external:route:/v1/mounted"),
            "missing /v1/mounted in {ids:?}"
        );
    }

    #[test]
    fn inner_block_non_router_shadow_preserves_outer_router() {
        let (_, rows) = resolve_source(
            r#"package p
import (
	"github.com/gin-gonic/gin"
	"example.com/other"
)
func setup() any { return nil }
func h() {}
func reg() {
	r := gin.New()
	{
		var r *other.T
		_ = r
	}
	{
		r := setup()
		_ = r
	}
	r.GET("/x", h)
}
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/x"]);
    }

    #[test]
    fn net_http_import_alias_keeps_handlefunc_route() {
        let (_, rows) = resolve_source(
            r#"package p
import nethttp "net/http"
func h(w nethttp.ResponseWriter, r *nethttp.Request) {}
func reg() {
	nethttp.HandleFunc("/x", h)
}
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/x"]);
    }

    #[test]
    fn strip_helper_method_respects_receiver_type() {
        let (_, rows) = resolve_source(
            r#"package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type A struct{}
type B struct{}
func (A) Wrap(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
func (B) Wrap(h http.Handler) http.Handler { return h }
func (A) MW() func(http.Handler) http.Handler {
	return func(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
}
func (B) MW() func(http.Handler) http.Handler {
	return func(h http.Handler) http.Handler { return h }
}
func h(w http.ResponseWriter, r *http.Request) {}
func reg() {
	m1 := http.NewServeMux()
	m1.HandleFunc("/ok-lit", h)
	http.ListenAndServe(":80", B{}.Wrap(m1))

	var b B
	m2 := http.NewServeMux()
	m2.HandleFunc("/ok-var", h)
	http.ListenAndServe(":81", b.Wrap(m2))

	m3 := http.NewServeMux()
	m3.HandleFunc("/bad", h)
	http.ListenAndServe(":82", A{}.Wrap(m3))

	r1 := chi.NewRouter()
	r1.Use(b.MW())
	r1.Get("/ok-mw", h)

	r2 := chi.NewRouter()
	r2.Use(A{}.MW())
	r2.Get("/bad-mw", h)
}
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        for want in [
            "external:route:/ok-lit",
            "external:route:/ok-var",
            "external:route:/ok-mw",
        ] {
            assert!(ids.contains(&want), "missing {want} in {ids:?}");
        }
        for bad in ["external:route:/bad", "external:route:/bad-mw"] {
            assert!(!ids.contains(&bad), "unexpected {bad} in {ids:?}");
        }
    }

    #[test]
    fn pkg_level_holder_var_field_router_keeps_route() {
        let (_, rows) = resolve_source(
            r#"package p
import "net/http"
type Server struct { mux *http.ServeMux }
var srv = &Server{mux: http.NewServeMux()}
func h(w http.ResponseWriter, r *http.Request) {}
func reg() {
	srv.mux.HandleFunc("/x", h)
	unknownSrv.mux.HandleFunc("/bad", h)
}
"#
            .to_owned(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(ids, vec!["external:route:/x"]);
    }
}
