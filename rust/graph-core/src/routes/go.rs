// Placement is a property of the constructed router, including uses that
// follow its registrations. Collect evidence before emitting any edges.
use super::*;

type Binding<'a> = (&'a str, &'a str); // function and local name

#[derive(Default)]
pub(super) struct Placements<'a> {
    pub served: HashSet<Binding<'a>>,
    pub hidden: HashSet<Binding<'a>>,
    pub hidden_fields: HashSet<&'a str>,
    pub rewritten_decls: HashSet<usize>,
    pub imports: HashMap<&'a str, &'static str>,
    pub router_fields: HashMap<&'a str, &'static str>,
    pub pkg_consts: HashMap<&'a str, String>,
    pub unplaced_params: HashSet<Binding<'a>>,
    mounts: HashMap<Binding<'a>, (Binding<'a>, String)>,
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
    if let Some(body) = raw.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
        return Some(body.to_owned());
    }
    let body = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"'))?;
    if !body.contains('\\') {
        return Some(body.to_owned());
    }
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'a' => out.push('\x07'),
            'b' => out.push('\x08'),
            'f' => out.push('\x0c'),
            'v' => out.push('\x0b'),
            _ => return None,
        }
    }
    Some(out)
}

pub(super) fn go_imports<'a>(root: Node, src: &'a str) -> HashMap<&'a str, &'static str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut imports = HashMap::new();
    for decl in root.children() {
        if decl.ty() != b"import_declaration" {
            continue;
        }
        let mut specs = Vec::new();
        for child in decl.children() {
            if child.ty() == b"import_spec" {
                specs.push(child);
            } else if child.ty() == b"import_spec_list" {
                specs.extend(
                    child
                        .children()
                        .into_iter()
                        .filter(|n| n.ty() == b"import_spec"),
                );
            }
        }
        for spec in specs {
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

fn is_mountable_fw(fw: &str) -> bool {
    matches!(fw, "http" | "chi" | "fiber")
}

/// Classify a parameter type node as a root router parameter.
/// Returns `Some((framework, unplaced))` for recognized root parameter types,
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
            Some((fw, is_mountable_fw(fw)))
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

pub(super) fn param_names<'a>(param_decl: Node, src: &'a str) -> Vec<&'a str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let Some(t) = param_decl.field(b"type") else {
        return Vec::new();
    };
    param_decl
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"identifier" && n.start() < t.start())
        .map(text)
        .collect()
}

fn func_param_slots<'a>(params: Node, src: &'a str) -> Vec<Option<&'a str>> {
    let mut slots = Vec::new();
    for p in params.children() {
        if p.ty() == b"parameter_declaration" {
            let names = param_names(p, src);
            if names.is_empty() {
                slots.push(None);
            } else {
                for n in names {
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
) -> HashMap<&'a str, &'static str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut fields: HashMap<&'a str, &'static str> = HashMap::new();
    let mut excluded: HashSet<&'a str> = HashSet::new();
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
        match n.ty() {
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
                            let names = f
                                .children()
                                .into_iter()
                                .filter(|c| c.ty() == b"field_identifier")
                                .collect::<Vec<_>>();
                            for name in names {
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
                let lhs = n.field(b"left").map(|l| list_items(l)).unwrap_or_default();
                let rhs = n.field(b"right").map(|r| list_items(r)).unwrap_or_default();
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
    fields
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

fn spec_names<'a>(spec: Node, src: &'a str) -> Vec<&'a str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let value_start = spec.field(b"value").map_or(spec.end(), |v| v.start());
    let type_start = spec.field(b"type").map_or(value_start, |t| t.start());
    spec.children()
        .into_iter()
        .filter(|n| n.ty() == b"identifier" && n.start() < type_start && n.start() < value_start)
        .map(text)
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
        b"interpreted_string_literal" | b"raw_string_literal" => unquote_go_string(text(node)),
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

fn go_pkg_constants<'a>(root: Node, src: &'a str) -> HashMap<&'a str, String> {
    let mut const_specs: Vec<(&'a str, Node)> = Vec::new();
    let mut var_specs: Vec<(&'a str, Node)> = Vec::new();
    let mut written_vars: HashSet<&'a str> = HashSet::new();

    for decl in root.children() {
        match decl.ty() {
            b"const_declaration" => {
                for spec in decl.children() {
                    if spec.ty() != b"const_spec" {
                        continue;
                    }
                    let names = spec_names(spec, src);
                    let vals = spec.field(b"value").map(list_items).unwrap_or_default();
                    if names.len() == vals.len() {
                        for (n, v) in names.into_iter().zip(vals) {
                            if n != "_" {
                                const_specs.push((n, v));
                            }
                        }
                    }
                }
            }
            b"var_declaration" => {
                for spec in decl.children() {
                    if spec.ty() != b"var_spec" {
                        continue;
                    }
                    let names = spec_names(spec, src);
                    let vals = spec.field(b"value").map(list_items).unwrap_or_default();
                    if names.len() == vals.len() {
                        for (n, v) in names.into_iter().zip(vals) {
                            if n != "_" {
                                var_specs.push((n, v));
                            }
                        }
                    }
                }
            }
            b"function_declaration" | b"method_declaration" => {
                collect_written_pkg_vars(decl, src, &mut written_vars);
            }
            _ => {}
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

    for _ in 0..5 {
        let mut changed = false;
        for &(name, val_node) in &candidates {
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
    values
}

/// Walk a function/method body recording identifiers written or addressed
/// when not shadowed by a local binding.
fn collect_written_pkg_vars<'a>(func: Node, src: &'a str, written: &mut HashSet<&'a str>) {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut locals: Vec<(&'a str, usize)> = Vec::new();
    let mut stack = vec![(func, func.end())];
    while let Some((n, mut end)) = stack.pop() {
        while locals.last().is_some_and(|(_, e)| *e <= n.start()) {
            locals.pop();
        }
        if matches!(
            n.ty(),
            b"block"
                | b"if_statement"
                | b"for_statement"
                | b"expression_switch_statement"
                | b"type_switch_statement"
                | b"select_statement"
                | b"communication_case"
                | b"expression_case"
                | b"func_literal"
        ) {
            end = n.end();
        }
        match n.ty() {
            b"parameter_declaration" => {
                for name in param_names(n, src) {
                    locals.push((name, end));
                }
            }
            b"short_var_declaration" => {
                if let Some(left) = n.field(b"left") {
                    for item in list_items(left) {
                        if item.ty() == b"identifier" {
                            locals.push((text(item), end));
                        }
                    }
                }
            }
            b"var_spec" | b"const_spec" => {
                for name in spec_names(n, src) {
                    locals.push((name, end));
                }
            }
            b"range_clause" => {
                let is_def = n.children().iter().any(|c| c.ty() == b":=");
                if let Some(left) = n.field(b"left") {
                    for item in list_items(left) {
                        let item = unparen(item);
                        if item.ty() == b"identifier" {
                            let name = text(item);
                            if is_def {
                                locals.push((name, end));
                            } else if !locals.iter().any(|(l, _)| *l == name) {
                                written.insert(name);
                            }
                        }
                    }
                }
            }
            b"type_switch_guard" => {
                if let Some(alias) = n.field(b"alias") {
                    locals.push((text(alias), end));
                }
            }
            b"receive_statement" => {
                let is_def = n.children().iter().any(|c| c.ty() == b":=");
                if let Some(left) = n.field(b"left") {
                    for item in list_items(left) {
                        if item.ty() == b"identifier" {
                            let name = text(item);
                            if is_def {
                                locals.push((name, end));
                            } else if !locals.iter().any(|(l, _)| *l == name) {
                                written.insert(name);
                            }
                        }
                    }
                }
            }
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
                if let Some(op) = n.children().into_iter().find(|c| c.ty() != b"comment") {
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
                if let (Some(op), Some(operand)) = (n.field(b"operator"), n.field(b"operand")) {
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
        // Push children in reverse order; for short_var_declaration / var_spec /
        // const_spec push left after right so RHS is visited before LHS binds.
        stack.extend(n.children().into_iter().rev().map(|c| (c, end)));
    }
}

fn two_arg_strip_prefix_handler(call: Node, src: &str) -> Option<Node> {
    let text = |n: Node| &src[n.start()..n.end()];
    let fun = unparen(call.field(b"function")?);
    if fun.ty() != b"selector_expression" {
        return None;
    }
    if text(fun.field(b"field")?) != "StripPrefix" {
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

fn call_short_name<'a>(call: Node, src: &'a str) -> Option<&'a str> {
    let text = |n: Node| &src[n.start()..n.end()];
    let fun = unparen(call.field(b"function")?);
    match fun.ty() {
        b"identifier" => Some(text(fun)),
        b"selector_expression" => fun.field(b"field").map(text),
        _ => None,
    }
}

fn stripped_params(
    params: &[Option<&str>],
    body: Node,
    src: &str,
    strip_params: &HashMap<&str, Vec<bool>>,
) -> Vec<bool> {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut stripped = vec![false; params.len()];
    let mut index: HashMap<&str, usize> = HashMap::new();
    for (i, p) in params.iter().enumerate() {
        if let Some(name) = *p {
            index.insert(name, i);
        }
    }
    if index.is_empty() {
        return stripped;
    }
    let mark_in = |arg: Node, stripped: &mut [bool]| {
        let mut s = vec![arg];
        while let Some(n) = s.pop() {
            if n.ty() == b"identifier" {
                if let Some(&i) = index.get(text(n)) {
                    stripped[i] = true;
                }
            }
            s.extend(n.children());
        }
    };
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if n.ty() == b"call_expression" {
            if let Some(handler) = two_arg_strip_prefix_handler(n, src) {
                mark_in(handler, &mut stripped);
            } else if let Some(name) = call_short_name(n, src) {
                if let Some(mask) = strip_params.get(name) {
                    let args = call_args(n);
                    for (i, &strips) in mask.iter().enumerate() {
                        if strips && i < args.len() {
                            mark_in(args[i], &mut stripped);
                        }
                    }
                }
            }
        }
        stack.extend(n.children());
    }
    stripped
}

fn func_lit_strips(lit: Node, src: &str, strip_params: &HashMap<&str, Vec<bool>>) -> bool {
    let (Some(params), Some(body)) = (lit.field(b"parameters"), lit.field(b"body")) else {
        return false;
    };
    let slots = func_param_slots(params, src);
    stripped_params(&slots, body, src, strip_params)
        .into_iter()
        .any(|b| b)
}

fn compute_strip_helpers<'a>(
    root: Node,
    src: &'a str,
) -> (HashMap<&'a str, Vec<bool>>, HashSet<&'a str>) {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut funcs: Vec<(&'a str, Vec<Option<&'a str>>, Node)> = Vec::new();
    for decl in root.children() {
        if !matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
            continue;
        }
        let (Some(name), Some(params), Some(body)) = (
            decl.field(b"name"),
            decl.field(b"parameters"),
            decl.field(b"body"),
        ) else {
            continue;
        };
        funcs.push((text(name), func_param_slots(params, src), body));
    }

    let mut strip_params: HashMap<&'a str, Vec<bool>> = HashMap::new();
    for _ in 0..8 {
        let mut changed = false;
        for &(name, ref slots, body) in &funcs {
            let next = stripped_params(slots, body, src, &strip_params);
            if next.iter().any(|&b| b) {
                let entry = strip_params.entry(name).or_default();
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

    let mut strip_factories: HashSet<&'a str> = HashSet::new();
    for &(name, _, body) in &funcs {
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            if n.ty() == b"func_literal" {
                if func_lit_strips(n, src, &strip_params) {
                    strip_factories.insert(name);
                    break;
                }
                continue;
            }
            stack.extend(n.children());
        }
    }
    (strip_params, strip_factories)
}

#[derive(Clone, Copy)]
struct LexBinding {
    decl_start: usize,
    fn_depth: usize,
    end: usize,
}

/// Evaluate whether an expression node can carry `strip_prefix` middleware.
fn expr_may_strip(
    expr: Node,
    src: &str,
    locals: &[(&str, LexBinding)],
    may_strip_decls: &HashSet<usize>,
    strip_params: &HashMap<&str, Vec<bool>>,
    strip_factories: &HashSet<&str>,
) -> bool {
    let text = |n: Node| &src[n.start()..n.end()];
    let expr = unparen(expr);
    let is_shadowed = |name: &str| locals.iter().any(|(n, _)| *n == name);
    match expr.ty() {
        b"func_literal" => func_lit_strips(expr, src, strip_params),
        b"call_expression" => {
            if one_arg_strip_prefix(expr, src, is_shadowed) {
                return true;
            }
            if let Some(fun) = expr.field(b"function").map(unparen) {
                if fun.ty() == b"identifier"
                    && !is_shadowed(text(fun))
                    && strip_factories.contains(text(fun))
                {
                    return true;
                }
            }
            false
        }
        b"identifier" => {
            let name = text(expr);
            if let Some((_, b)) = locals.iter().rev().find(|(n, _)| *n == name) {
                may_strip_decls.contains(&b.decl_start)
            } else {
                strip_params
                    .get(name)
                    .is_some_and(|mask| mask.iter().any(|&b| b))
            }
        }
        _ => false,
    }
}

/// Walk a function/method AST to collect:
/// - `rewritten_decls`: declaration offsets of bindings reassigned or addressed
///   inside an inner `func_literal`
/// - `deferred_uses`: `(router_binding_or_field, mw_decl_start)` recorded inside
///   functions/closures, resolved after all writes to `mw_decl_start` are seen
/// - `may_strip_decls`: bindings that may ever hold stripping middleware
/// - `returned_idents`: identifiers returned directly in a `return` statement
/// - `aliases`: `(alias_name, source_name)` inside the function
fn analyze_fn_bindings<'a>(
    func: Node,
    src: &'a str,
    fn_name: &'a str,
    router_fields: &HashMap<&'a str, &'static str>,
    strip_params: &HashMap<&'a str, Vec<bool>>,
    strip_factories: &HashSet<&'a str>,
    out_rewritten: &mut HashSet<usize>,
    out_hidden: &mut HashSet<Binding<'a>>,
    out_hidden_fields: &mut HashSet<&'a str>,
) {
    let text = |n: Node| &src[n.start()..n.end()];
    let mut locals: Vec<(&'a str, LexBinding)> = Vec::new();
    let mut may_strip: HashSet<usize> = HashSet::new();
    let mut mw_edges: Vec<(usize, usize)> = Vec::new(); // (from_decl, to_decl)
    let mut use_edges: Vec<(Option<Binding<'a>>, Option<&'a str>, usize)> = Vec::new();

    #[derive(Clone, Copy)]
    enum Action<'a> {
        Visit(Node, usize, usize), // node, scope_end, fn_depth
        Bind(&'a str, LexBinding),
    }

    let mut stack = vec![Action::Visit(func, func.end(), 0)];
    while let Some(action) = stack.pop() {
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
                } else if matches!(
                    n.ty(),
                    b"block"
                        | b"if_statement"
                        | b"for_statement"
                        | b"expression_switch_statement"
                        | b"type_switch_statement"
                        | b"select_statement"
                        | b"communication_case"
                        | b"expression_case"
                ) {
                    end = n.end();
                }

                let lookup = |locals: &[(&'a str, LexBinding)], name: &str| {
                    locals
                        .iter()
                        .rev()
                        .find(|(l, _)| *l == name)
                        .map(|(_, b)| *b)
                };

                match n.ty() {
                    b"parameter_declaration" => {
                        for name in param_names(n, src) {
                            if name != "_" {
                                locals.push((
                                    name,
                                    LexBinding {
                                        decl_start: n.start(),
                                        fn_depth,
                                        end,
                                    },
                                ));
                            }
                        }
                    }
                    b"short_var_declaration" => {
                        let lhs = n.field(b"left").map(list_items).unwrap_or_default();
                        let rhs = n.field(b"right").map(list_items).unwrap_or_default();
                        // Push binds first (processed AFTER RHS children).
                        for (i, item) in lhs.iter().enumerate() {
                            if item.ty() == b"identifier" {
                                let name = text(*item);
                                let decl_start = item.start();
                                // Check whether RHS currently marks this binding stripping.
                                if let Some(&r) = rhs.get(i).filter(|_| lhs.len() == rhs.len()) {
                                    let r_unparen = unparen(r);
                                    if expr_may_strip(
                                        r_unparen,
                                        src,
                                        &locals,
                                        &may_strip,
                                        strip_params,
                                        strip_factories,
                                    ) {
                                        may_strip.insert(decl_start);
                                    }
                                    if r_unparen.ty() == b"identifier" {
                                        if let Some(src_b) = lookup(&locals, text(r_unparen)) {
                                            mw_edges.push((src_b.decl_start, decl_start));
                                        }
                                    }
                                }
                                stack.push(Action::Bind(
                                    name,
                                    LexBinding {
                                        decl_start,
                                        fn_depth,
                                        end,
                                    },
                                ));
                            }
                        }
                        if let Some(right) = n.field(b"right") {
                            stack.push(Action::Visit(right, end, fn_depth));
                        }
                        continue;
                    }
                    b"var_spec" => {
                        let names = spec_names(n, src);
                        let vals = n.field(b"value").map(list_items).unwrap_or_default();
                        for (i, name) in names.iter().enumerate() {
                            let decl_start = n
                                .children()
                                .into_iter()
                                .find(|c| c.ty() == b"identifier" && text(*c) == *name)
                                .map_or(n.start(), |c| c.start());
                            if let Some(&r) = vals.get(i).filter(|_| names.len() == vals.len()) {
                                let r_unparen = unparen(r);
                                if expr_may_strip(
                                    r_unparen,
                                    src,
                                    &locals,
                                    &may_strip,
                                    strip_params,
                                    strip_factories,
                                ) {
                                    may_strip.insert(decl_start);
                                }
                                if r_unparen.ty() == b"identifier" {
                                    if let Some(src_b) = lookup(&locals, text(r_unparen)) {
                                        mw_edges.push((src_b.decl_start, decl_start));
                                    }
                                }
                            }
                            stack.push(Action::Bind(
                                name,
                                LexBinding {
                                    decl_start,
                                    fn_depth,
                                    end,
                                },
                            ));
                        }
                        if let Some(val) = n.field(b"value") {
                            stack.push(Action::Visit(val, end, fn_depth));
                        }
                        continue;
                    }
                    b"const_spec" => {
                        for name in spec_names(n, src) {
                            stack.push(Action::Bind(
                                name,
                                LexBinding {
                                    decl_start: n.start(),
                                    fn_depth,
                                    end,
                                },
                            ));
                        }
                        if let Some(val) = n.field(b"value") {
                            stack.push(Action::Visit(val, end, fn_depth));
                        }
                        continue;
                    }
                    b"range_clause" => {
                        let is_def = n.children().iter().any(|c| c.ty() == b":=");
                        if let Some(left) = n.field(b"left") {
                            for item in list_items(left) {
                                let item = unparen(item);
                                if item.ty() == b"identifier" {
                                    let name = text(item);
                                    if is_def {
                                        locals.push((
                                            name,
                                            LexBinding {
                                                decl_start: item.start(),
                                                fn_depth,
                                                end,
                                            },
                                        ));
                                    } else if let Some(b) = lookup(&locals, name) {
                                        if b.fn_depth < fn_depth {
                                            out_rewritten.insert(b.decl_start);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    b"type_switch_guard" => {
                        if let Some(alias) = n.field(b"alias") {
                            locals.push((
                                text(alias),
                                LexBinding {
                                    decl_start: alias.start(),
                                    fn_depth,
                                    end,
                                },
                            ));
                        }
                    }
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
                                    if let Some(&r) = rhs.get(i).filter(|_| lhs.len() == rhs.len())
                                    {
                                        let r_unparen = unparen(r);
                                        if expr_may_strip(
                                            r_unparen,
                                            src,
                                            &locals,
                                            &may_strip,
                                            strip_params,
                                            strip_factories,
                                        ) {
                                            may_strip.insert(b.decl_start);
                                        }
                                        if r_unparen.ty() == b"identifier" {
                                            if let Some(src_b) = lookup(&locals, text(r_unparen)) {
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
                                        let is_local = |name: &str| lookup(&locals, name).is_some();
                                        let target_field =
                                            field_router(recv, src, router_fields, is_local)
                                                .map(|(f, _)| f);
                                        let target_local = (recv.ty() == b"identifier")
                                            .then(|| (fn_name, text(recv)));
                                        for arg in call_args(n) {
                                            let arg_u = unparen(arg);
                                            if expr_may_strip(
                                                arg_u,
                                                src,
                                                &locals,
                                                &may_strip,
                                                strip_params,
                                                strip_factories,
                                            ) {
                                                if let Some(f) = target_field {
                                                    out_hidden_fields.insert(f);
                                                }
                                                if let Some(k) = target_local {
                                                    out_hidden.insert(k);
                                                }
                                            }
                                            if arg_u.ty() == b"identifier" {
                                                if let Some(mw_b) = lookup(&locals, text(arg_u)) {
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
                stack.extend(
                    n.children()
                        .into_iter()
                        .rev()
                        .map(|c| Action::Visit(c, end, fn_depth)),
                );
            }
        }
    }

    // Propagate may_strip through middleware variable aliases to fixed point.
    let mut adj: HashMap<usize, Vec<usize>> = HashMap::new();
    for (from, to) in mw_edges {
        adj.entry(from).or_default().push(to);
    }
    let mut todo: Vec<usize> = may_strip.iter().copied().collect();
    while let Some(from) = todo.pop() {
        if let Some(nexts) = adj.get(&from) {
            for &to in nexts {
                if may_strip.insert(to) {
                    todo.push(to);
                }
            }
        }
    }
    // Resolve deferred r.Use(mw) edges (handles post-closure mutation).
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
}

impl<'a> Placements<'a> {
    pub fn mounted_path(&self, mut binding: Binding<'a>) -> Option<String> {
        let mut path = String::new();
        let mut seen = HashSet::new();
        while let Some((parent, prefix)) = self.mounts.get(&binding) {
            if !seen.insert(binding)
                || self.hidden.contains(&binding)
                || prefix.len() + path.len() > 2048
            {
                return None;
            }
            path = crate::edges::routes::join(prefix, &path);
            binding = *parent;
        }
        (!self.hidden.contains(&binding)).then_some(path)
    }

    pub fn collect(root: Node, src: &'a str) -> Self {
        let mut result = Self::default();
        let text = |n: Node| &src[n.start()..n.end()];
        result.imports = go_imports(root, src);
        result.router_fields = compute_router_fields(root, src, &result.imports);
        result.pkg_consts = go_pkg_constants(root, src);
        let (strip_params, strip_factories) = compute_strip_helpers(root, src);

        let mut parameters: HashMap<(&'a str, usize), (&'a str, bool)> = HashMap::new();
        let functions = root.children();
        for f in &functions {
            if !matches!(f.ty(), b"function_declaration" | b"method_declaration") {
                continue;
            }
            let is_method = f.ty() == b"method_declaration";
            let (Some(name), Some(params)) = (f.field(b"name"), f.field(b"parameters")) else {
                continue;
            };
            let mut slot = 0;
            for param in params
                .children()
                .into_iter()
                .filter(|n| n.ty() == b"parameter_declaration")
            {
                if let Some(t) = param.field(b"type") {
                    let names = param_names(param, src);
                    if let Some((_fw, unplaced)) = param_root_type(t, src, &result.imports) {
                        for (i, p) in names.iter().enumerate() {
                            if is_method {
                                if unplaced {
                                    result.unplaced_params.insert((text(name), *p));
                                } else {
                                    result.served.insert((text(name), *p));
                                }
                            } else {
                                parameters.insert((text(name), slot + i), (*p, unplaced));
                                if unplaced {
                                    result.unplaced_params.insert((text(name), *p));
                                }
                            }
                        }
                    }
                    slot += names.len().max(1);
                }
            }
        }

        let mut forwarded: HashMap<Binding<'a>, Vec<Binding<'a>>> = HashMap::new();
        let mut sources: HashMap<Binding<'a>, Binding<'a>> = HashMap::new();
        let mut aliases: HashMap<Binding<'a>, Vec<Binding<'a>>> = HashMap::new();

        for f in functions {
            if !matches!(f.ty(), b"function_declaration" | b"method_declaration") {
                continue;
            }
            let Some(name) = f.field(b"name").map(text) else {
                continue;
            };

            // Pass 1: closure rewrites, address-of escapes, middleware StripPrefix.
            analyze_fn_bindings(
                f,
                src,
                name,
                &result.router_fields,
                &strip_params,
                &strip_factories,
                &mut result.rewritten_decls,
                &mut result.hidden,
                &mut result.hidden_fields,
            );

            // Pass 2: scoped locals (for Mount prefix eval & field base checks),
            // StripPrefix calls, stripping helpers, Mounts, serves, direct returns,
            // aliases, and parameter forwarding.
            let mut locals: Vec<(&'a str, usize, Option<String>)> = Vec::new();
            let mut mountable_locals: HashSet<&'a str> = HashSet::new();
            let mut stack = vec![(f, f.end())];
            while let Some((n, mut end)) = stack.pop() {
                while locals.last().is_some_and(|(_, e, _)| *e <= n.start()) {
                    locals.pop();
                }
                if matches!(
                    n.ty(),
                    b"block"
                        | b"if_statement"
                        | b"for_statement"
                        | b"expression_switch_statement"
                        | b"type_switch_statement"
                        | b"select_statement"
                        | b"communication_case"
                        | b"expression_case"
                        | b"func_literal"
                ) {
                    end = n.end();
                }
                match n.ty() {
                    b"parameter_declaration" => {
                        for p in param_names(n, src) {
                            locals.push((p, end, None));
                        }
                    }
                    b"short_var_declaration" => {
                        let lhs = n.field(b"left").map(list_items).unwrap_or_default();
                        let rhs = n.field(b"right").map(list_items).unwrap_or_default();
                        for (i, item) in lhs.iter().enumerate() {
                            if item.ty() != b"identifier" {
                                continue;
                            }
                            let lname = text(*item);
                            if let Some(&r) = rhs.get(i).filter(|_| lhs.len() == rhs.len()) {
                                let r_u = unparen(r);
                                if let Some((_fw, mountable)) =
                                    constructor_framework(r_u, src, &result.imports, |pkg| {
                                        locals.iter().any(|(l, _, _)| *l == pkg)
                                    })
                                {
                                    if mountable {
                                        mountable_locals.insert(lname);
                                    }
                                } else if r_u.ty() == b"identifier" {
                                    let rname = text(r_u);
                                    aliases
                                        .entry((name, rname))
                                        .or_default()
                                        .push((name, lname));
                                    aliases
                                        .entry((name, lname))
                                        .or_default()
                                        .push((name, rname));
                                }
                            }
                            locals.push((lname, end, None));
                        }
                    }
                    b"var_spec" => {
                        for v in spec_names(n, src) {
                            locals.push((v, end, None));
                        }
                    }
                    b"const_spec" => {
                        let names = spec_names(n, src);
                        let vals = n.field(b"value").map(list_items).unwrap_or_default();
                        for (i, cname) in names.iter().enumerate() {
                            let val = vals
                                .get(i)
                                .filter(|_| names.len() == vals.len())
                                .and_then(|v| eval_go_string(*v, src, &locals, &result.pkg_consts));
                            locals.push((cname, end, val));
                        }
                    }
                    b"return_statement" => {
                        for child in n.children() {
                            for item in list_items(child) {
                                let item = unparen(item);
                                if item.ty() == b"identifier" {
                                    let rname = text(item);
                                    if mountable_locals.contains(rname) {
                                        result.hidden.insert((name, rname));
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
                                    if framework_of(text(pkg), &result.imports) == "http"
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
                                                        .filter(|_| v.ty() == b"literal_element")
                                                        .unwrap_or(v);
                                                    let vn = unparen(vn);
                                                    if text(kn) == "Handler"
                                                        && vn.ty() == b"identifier"
                                                    {
                                                        result.served.insert((name, text(vn)));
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
                            stack.extend(n.children().into_iter().rev().map(|c| (c, end)));
                            continue;
                        };
                        let fun_u = unparen(fun_node);
                        let fun = text(fun_u);
                        let args = call_args(n);
                        let is_local = |id: &str| locals.iter().any(|(l, _, _)| *l == id);
                        if let Some(handler) = two_arg_strip_prefix_handler(n, src) {
                            result.hide_wrapped(handler, src, name, &locals);
                        } else if let Some((recv, sel)) = (fun_u.ty() == b"selector_expression")
                            .then(|| (fun_u.field(b"operand"), fun_u.field(b"field")))
                            .and_then(|(a, b)| Some((a?, b?)))
                        {
                            let recv_u = unparen(recv);
                            let method = text(sel);
                            let fw_recv = (recv_u.ty() == b"identifier" && !is_local(text(recv_u)))
                                .then(|| framework_of(text(recv_u), &result.imports))
                                .unwrap_or("");
                            if (fw_recv == "http"
                                && matches!(
                                    method,
                                    "ListenAndServe" | "ListenAndServeTLS" | "Serve" | "ServeTLS"
                                ))
                                || (fw_recv == "httptest"
                                    && matches!(
                                        method,
                                        "NewServer" | "NewTLSServer" | "NewUnstartedServer"
                                    ))
                            {
                                if let Some(&target) = args.last() {
                                    let target = unparen(target);
                                    if target.ty() == b"identifier" {
                                        result.served.insert((name, text(target)));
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
                                result.served.insert((name, text(recv_u)));
                            } else if method == "Mount" && args.len() == 2 {
                                let target = unparen(args[1]);
                                if target.ty() == b"identifier" && recv_u.ty() == b"identifier" {
                                    let key = (name, text(target));
                                    let prefix =
                                        eval_go_string(args[0], src, &locals, &result.pkg_consts);
                                    if let Some(prefix) = prefix.filter(|v| v.starts_with('/')) {
                                        let mount = ((name, text(recv_u)), prefix);
                                        if result
                                            .mounts
                                            .insert(key, mount.clone())
                                            .is_some_and(|prev| prev != mount)
                                        {
                                            result.hidden.insert(key);
                                        }
                                    } else {
                                        result.hidden.insert(key);
                                    }
                                } else {
                                    // A wrapper or field router may add an unknown
                                    // prefix or select a different router.
                                    result.hide_wrapped(target, src, name, &locals);
                                }
                            }
                        }
                        // Same-file stripping helpers (e.g. wrap(r), outer(m), register(m, files)).
                        if let Some(callee) = call_short_name(n, src) {
                            if let Some(mask) = strip_params.get(callee) {
                                for (i, &strips) in mask.iter().enumerate() {
                                    if strips && i < args.len() {
                                        result.hide_wrapped(args[i], src, name, &locals);
                                    }
                                }
                            }
                        }
                        // Same-file root parameter forwarding.
                        if !parameters.is_empty() && fun_u.ty() == b"identifier" {
                            for (i, arg) in args.iter().enumerate() {
                                let Some(&(param, _unplaced)) = parameters.get(&(fun, i)) else {
                                    continue;
                                };
                                let arg_u = unparen(*arg);
                                let dest = (fun, param);
                                let from = (name, text(arg_u));
                                if arg_u.ty() != b"identifier"
                                    || sources.insert(dest, from).is_some_and(|prev| prev != from)
                                {
                                    result.hidden.insert(dest);
                                }
                                forwarded.entry(from).or_default().push(dest);
                            }
                        }
                    }
                    _ => {}
                }
                stack.extend(n.children().into_iter().rev().map(|c| (c, end)));
            }
        }

        // Parameters with no visible caller have no constructor escape.
        for ((fun, _), (param, unplaced)) in parameters {
            if !unplaced && !sources.contains_key(&(fun, param)) {
                result.served.insert((fun, param));
            }
        }
        // Propagate hidden through aliases (one pass per step via worklist).
        let mut hidden_todo: Vec<Binding<'a>> = result.hidden.iter().copied().collect();
        while let Some(from) = hidden_todo.pop() {
            if let Some(next) = aliases.get(&from) {
                hidden_todo.extend(next.iter().copied().filter(|b| result.hidden.insert(*b)));
            }
        }
        // Propagate known mounts to aliases of a mounted router (e.g. alias := api).
        let mount_entries: Vec<(Binding<'a>, (Binding<'a>, String))> =
            result.mounts.iter().map(|(k, v)| (*k, v.clone())).collect();
        let mut mount_todo: Vec<(Binding<'a>, (Binding<'a>, String))> = mount_entries;
        while let Some((from, mount)) = mount_todo.pop() {
            if let Some(nexts) = aliases.get(&from) {
                for &next in nexts {
                    if !result.mounts.contains_key(&next) {
                        result.mounts.insert(next, mount.clone());
                        mount_todo.push((next, mount.clone()));
                    }
                }
            }
        }
        // Propagate the known placement, including suppression, to a fixed
        // point. Each binding is enqueued at most once per pass even in cycles.
        for set in [&mut result.served, &mut result.hidden] {
            let mut todo = set.iter().copied().collect::<Vec<_>>();
            while let Some(from) = todo.pop() {
                if let Some(next) = forwarded.get(&from) {
                    todo.extend(next.iter().copied().filter(|b| set.insert(*b)));
                }
            }
        }
        result
    }

    fn hide_wrapped(
        &mut self,
        target: Node,
        src: &'a str,
        name: &'a str,
        outer_locals: &[(&'a str, usize, Option<String>)],
    ) {
        let text = |n: Node| &src[n.start()..n.end()];
        let is_outer_local = |id: &str| outer_locals.iter().any(|(l, _, _)| *l == id);
        let mut stack = vec![(target, target.end())];
        let mut locals = Vec::new();
        while let Some((n, mut end)) = stack.pop() {
            if matches!(n.ty(), b"func_literal" | b"block") {
                end = n.end();
            }
            if matches!(n.ty(), b"parameter_declaration" | b"short_var_declaration") {
                if let Some(binding) = n.field(b"name").or_else(|| n.field(b"left")) {
                    locals.push((text(binding), end));
                }
            } else if n.ty() == b"selector_expression" {
                if let Some((field, _fw)) =
                    field_router(n, src, &self.router_fields, is_outer_local)
                {
                    self.hidden_fields.insert(field);
                }
            } else if n.ty() == b"identifier" {
                let key = text(n);
                if !locals
                    .iter()
                    .any(|&(local, until)| local == key && n.start() < until)
                {
                    self.hidden.insert((name, key));
                }
            }
            stack.extend(n.children().into_iter().rev().map(|child| (child, end)));
        }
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
}
