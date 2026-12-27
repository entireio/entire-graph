//! Package-scoped Go HTTP route resolution.
//!
//! Operates on one Go package (same directory and same `package` clause;
//! malformed files without a valid package clause are isolated). Resolves:
//! - handlers across files of the package,
//! - struct-field root routers (7 framework root types plus constructor-assigned
//!   fields, excluding non-root/group/conflicting-framework fields),
//! - package-level router variables (excluding reassigned/addressed/duplicate),
//! - package-level string constants and never-written package string variables
//!   under Go lexical scoping (parameters, locals and local consts shadow them),
//! - cross-file returned-router factories mounted by a caller with a static
//!   prefix (same-file returned routers remain omitted to preserve existing
//!   single-file accuracy rules),
//! - inbound `CALLS` edges from the registering function to each resolved
//!   named handler, kept separate from `reg.handled`.
use super::*;
use sha2::{Digest, Sha256};

#[path = "go/facts.rs"]
mod facts;
#[path = "go/walk.rs"]
mod walk;

pub(super) use walk::resolve_package;

/// Return a Go file's package key `(dir, package_name)`.
///
/// Files without a valid `package` clause (or non-UTF-8 files) receive an
/// isolated per-file key so a malformed file never corrupts sibling files in
/// the same directory. `pkg` and `pkg_test` stay distinct packages, matching Go.
pub(super) fn package_key(f: &File) -> (String, String) {
    let dir = f.path.rsplit_once('/').map_or("", |(d, _)| d).to_owned();
    let Ok(src) = std::str::from_utf8(&f.content) else {
        return (dir, format!("\0file:{}", f.path));
    };
    if let Some(pkg) = parse_package_name(src) {
        (dir, pkg.to_owned())
    } else {
        (dir, format!("\0file:{}", f.path))
    }
}

/// Extract the identifier from a Go `package <ident>` clause, skipping leading
/// comments and whitespace.
fn parse_package_name(src: &str) -> Option<&str> {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                if i + 1 >= bytes.len() {
                    return None;
                }
                i += 2;
            }
            _ => break,
        }
    }
    let rest = src.get(i..)?.strip_prefix("package")?;
    let first = rest.as_bytes().first().copied()?;
    if !matches!(first, b' ' | b'\t' | b'\r' | b'\n' | b'/') {
        return None;
    }
    let mut j = 0;
    let rbytes = rest.as_bytes();
    while j < rbytes.len() {
        match rbytes[j] {
            b' ' | b'\t' | b'\r' | b'\n' => j += 1,
            b'/' if rbytes.get(j + 1) == Some(&b'*') => {
                j += 2;
                while j + 1 < rbytes.len() && !(rbytes[j] == b'*' && rbytes[j + 1] == b'/') {
                    j += 1;
                }
                if j + 1 >= rbytes.len() {
                    return None;
                }
                j += 2;
            }
            _ => break,
        }
    }
    let name_rest = rest.get(j..)?;
    let first_char = name_rest.chars().next()?;
    if !(first_char == '_' || unicode_ident::is_xid_start(first_char)) {
        return None;
    }
    let end = name_rest
        .find(|c: char| !unicode_ident::is_xid_continue(c))
        .unwrap_or(name_rest.len());
    let name = &name_rest[..end];
    if name.is_empty() || name == "_" {
        return None;
    }
    Some(name)
}

/// Compute a deterministic digest over all files in one Go package.
pub(super) fn package_fingerprint(files: &[&File]) -> [u8; 32] {
    let mut ordered: Vec<&File> = files.to_vec();
    ordered.sort_by(|a, b| a.path.cmp(&b.path));
    let mut h = Sha256::new();
    let hash_field = |h: &mut Sha256, bytes: &[u8]| {
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    };
    for f in ordered {
        hash_field(&mut h, f.path.as_bytes());
        h.update([f.skip as u8]);
        hash_field(&mut h, &f.content);
        h.update((f.symbols.len() as u64).to_le_bytes());
        for s in &f.symbols {
            hash_field(&mut h, s.id.as_bytes());
            hash_field(&mut h, s.kind.as_bytes());
            hash_field(&mut h, s.name.as_bytes());
            hash_field(&mut h, s.qualified_name.as_bytes());
            hash_field(&mut h, s.container_id.as_bytes());
            h.update(s.start_line.to_le_bytes());
            h.update(s.end_line.to_le_bytes());
        }
    }
    h.finalize().into()
}

/// Fast check: does `src` mention any Go route, mount, or prefix call?
pub(super) fn file_has_route_hint(src: &str) -> bool {
    re!(
        r"\b(?:HandleFunc|Handle|MethodFunc|Method|GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|CONNECT|TRACE|Get|Post|Put|Patch|Delete|Head|Options|Connect|Trace|Any|All|Group|Route|Mount|PathPrefix|StripPrefix)\s*\("
    )
    .is_match(src)
}

/// Fast check: skip parsing a package if no file mentions any route/mount/prefix call.
pub(super) fn package_has_route_hint(files: &[&File]) -> bool {
    files
        .iter()
        .any(|f| std::str::from_utf8(&f.content).is_ok_and(file_has_route_hint))
}

/// Result partitioned by file index within a package for cache storage.
#[derive(Default)]
pub(super) struct PackageOutput {
    pub per_file: Vec<FileOutput>,
}

#[derive(Default)]
pub(super) struct FileOutput {
    pub named: Vec<Relation>,
    pub inline: Vec<Relation>,
    pub calls: Vec<Relation>,
}

const MAX_MOUNT_DEPTH: usize = 16;
const MAX_FACTORY_EXPANSIONS: usize = 1024;
const MAX_FACTORY_EDGES: usize = 8192;
const MAX_PATH_LEN: usize = 2048;
const CALL_REASON: &str = "Go route registration binds handler function";

fn root_framework_for_type(raw_type: &str) -> Option<&'static str> {
    let t = raw_type.trim().trim_start_matches('*').trim();
    match t {
        "http.ServeMux" => Some("http"),
        "chi.Mux" => Some("chi"),
        "gin.Engine" => Some("gin"),
        "echo.Echo" => Some("echo"),
        "fiber.App" => Some("fiber"),
        "mux.Router" => Some("mux"),
        "httprouter.Router" => Some("httprouter"),
        _ => None,
    }
}

fn constructor_framework_node(node: Node, src: &str) -> Option<&'static str> {
    let mut cur = node;
    while cur.ty() == b"parenthesized_expression" {
        cur = cur.children().into_iter().next()?;
    }
    if cur.ty() == b"unary_expression" {
        let op = src
            .get(cur.start()..cur.field(b"operand")?.start())
            .map(str::trim)?;
        if op == "&" {
            cur = cur.field(b"operand")?;
            while cur.ty() == b"parenthesized_expression" {
                cur = cur.children().into_iter().next()?;
            }
        } else {
            return None;
        }
    }
    match cur.ty() {
        b"call_expression" => {
            let fun = node_text(src, cur.field(b"function")?).trim();
            match fun {
                "http.NewServeMux" => Some("http"),
                "chi.NewRouter" | "chi.NewMux" => Some("chi"),
                "gin.New" | "gin.Default" => Some("gin"),
                "echo.New" => Some("echo"),
                "fiber.New" => Some("fiber"),
                "mux.NewRouter" => Some("mux"),
                "httprouter.New" => Some("httprouter"),
                _ => None,
            }
        }
        b"composite_literal" => {
            let ty = node_text(src, cur.field(b"type")?).trim();
            (ty == "http.ServeMux").then_some("http")
        }
        _ => None,
    }
}

/// If `node` is a `.Group(first_arg, ...)` call, return `(receiver_node, first_arg_node)`.
fn is_group_call_node(node: Node, src: &str) -> Option<(Node, Node)> {
    let mut cur = node;
    while cur.ty() == b"parenthesized_expression" {
        cur = cur.children().into_iter().next()?;
    }
    if cur.ty() != b"call_expression" {
        return None;
    }
    let fun = cur.field(b"function")?;
    let (recv, field) = split_selector(fun, src)?;
    if field != "Group" {
        return None;
    }
    let first_arg = call_args(cur).into_iter().next()?;
    Some((recv, first_arg))
}

/// Classify a Go `interface_type` node as clearly non-router when it declares
/// methods and none look like router registration/grouping methods.
fn interface_looks_non_router(iface: Node, src: &str) -> bool {
    let mut saw_method = false;
    let mut stack = vec![iface];
    while let Some(n) = stack.pop() {
        if n.ty() == b"method_elem" {
            saw_method = true;
            let text = node_text(src, n);
            let name = n.field(b"name").map(|m| node_text(src, m)).unwrap_or("");
            if matches!(
                name,
                "Group" | "Route" | "Mount" | "HandleFunc" | "Handle" | "MethodFunc" | "Method"
            ) {
                return false;
            }
            if matches!(
                name,
                "GET"
                    | "POST"
                    | "PUT"
                    | "PATCH"
                    | "DELETE"
                    | "HEAD"
                    | "OPTIONS"
                    | "CONNECT"
                    | "TRACE"
                    | "Get"
                    | "Post"
                    | "Put"
                    | "Patch"
                    | "Delete"
                    | "Head"
                    | "Options"
                    | "Connect"
                    | "Trace"
                    | "Any"
                    | "All"
            ) {
                let is_handler_sig = text.contains("Handler")
                    || text.contains("func(")
                    || text.contains("Context")
                    || text.contains("Ctx");
                if is_handler_sig {
                    return false;
                }
            }
            continue;
        }
        stack.extend(n.children());
    }
    saw_method
}

fn is_mountable_framework(fw: &str) -> bool {
    matches!(fw, "chi" | "fiber" | "http")
}

fn is_known_non_router_type(raw_type: &str) -> bool {
    let t = raw_type.trim().trim_start_matches('*').trim();
    matches!(
        t,
        "gin.Context" | "fiber.Ctx" | "http.Client" | "http.Request" | "http.ResponseWriter"
    )
}

fn is_known_group_type(raw_type: &str) -> bool {
    let t = raw_type.trim().trim_start_matches('*').trim();
    matches!(
        t,
        "gin.RouterGroup" | "echo.Group" | "chi.Router" | "fiber.Router" | "fiber.Group"
    )
}

/// Return true if `ty` introduces a Go lexical block/scope in the AST.
fn is_scope_node(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"function_declaration"
            | b"method_declaration"
            | b"block"
            | b"if_statement"
            | b"for_statement"
            | b"expression_switch_statement"
            | b"type_switch_statement"
            | b"select_statement"
            | b"communication_case"
            | b"expression_case"
            | b"default_case"
            | b"func_literal"
    )
}

/// Return true if `ty` is a Go declaration/assignment node whose LHS bindings
/// take effect after its children are visited.
fn is_decl_node(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"short_var_declaration"
            | b"var_spec"
            | b"const_spec"
            | b"range_clause"
            | b"receive_statement"
    )
}

/// Unique synthetic function key for an executable `func_literal` inside a
/// top-level `var` initializer so sibling closures never share binding keys.
fn var_init_fn_key(pidx: usize, start_byte: usize) -> FnKey {
    FnKey::func(&format!("\0varinit:{pidx}:{start_byte}"))
}

/// Unique synthetic function key for a `func init()` declaration so separate
/// initializers across files never share local placement/hide/served keys.
fn init_decl_fn_key(pidx: usize, start_byte: usize) -> FnKey {
    FnKey::func(&format!("\0init:{pidx}:{start_byte}"))
}

/// Extract `(identifier_names, introduces_new_binding)` for Go declaration and
/// range/receive/type-switch nodes.
fn decl_binding_idents<'a>(node: Node, src: &'a str) -> (Vec<&'a str>, bool) {
    match node.ty() {
        b"short_var_declaration" => (
            node.field(b"left")
                .map(|l| {
                    expr_list_children(l)
                        .into_iter()
                        .filter(|c| c.ty() == b"identifier")
                        .map(|c| node_text(src, c))
                        .collect()
                })
                .unwrap_or_default(),
            true,
        ),
        b"var_spec" | b"const_spec" => (spec_names_and_values(node, src).0, true),
        b"range_clause" | b"receive_statement" => {
            let op = src
                .get(
                    node.field(b"left").map_or(node.start(), |l| l.end())
                        ..node.field(b"right").map_or(node.end(), |r| r.start()),
                )
                .unwrap_or("");
            let idents = node
                .field(b"left")
                .map(|l| {
                    expr_list_children(l)
                        .into_iter()
                        .filter(|c| c.ty() == b"identifier")
                        .map(|c| node_text(src, c))
                        .collect()
                })
                .unwrap_or_default();
            (idents, op.contains(":="))
        }
        b"type_switch_statement" => (
            node.field(b"alias")
                .map(|a| {
                    expr_list_children(a)
                        .into_iter()
                        .filter(|c| c.ty() == b"identifier")
                        .map(|c| node_text(src, c))
                        .collect()
                })
                .unwrap_or_default(),
            true,
        ),
        _ => (Vec::new(), false),
    }
}

fn type_base_name(raw_type: &str) -> Option<&str> {
    let t = raw_type.trim().trim_start_matches('*').trim();
    if is_bare_ident(t) {
        Some(t)
    } else {
        None
    }
}

fn node_text<'a>(src: &'a str, n: Node) -> &'a str {
    src.get(n.start()..n.end()).unwrap_or("")
}

/// Unquote a single Go interpreted (`"..."`) or raw (`` `...` ``) string literal.
/// Rejects unescaped internal closing quotes so concatenated expressions like
/// `"/api" + "/v1"` are never mistaken for one literal.
fn unquote_go_string(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() >= 2 && raw.starts_with('`') && raw.ends_with('`') {
        let inner = &raw[1..raw.len() - 1];
        return (!inner.contains('`')).then(|| inner.to_owned());
    }
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '"' {
                return None;
            }
            if c == '\\' {
                match chars.next()? {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    _ => return None,
                }
            } else {
                out.push(c);
            }
        }
        return Some(out);
    }
    None
}

/// Evaluate a Go static string expression from an AST node, consulting `lookup`
/// strictly for identifiers. Returns `None` for any non-static expression.
///
/// Go intentionally uses this strict AST string/`+` evaluator rather than
/// `edges::routes::expression`, which also evaluates JS template literals,
/// Python f-strings, and array `.join()` calls that are not valid Go static
/// string expressions and would create false positives.
fn eval_go_string_node<'a>(
    node: Node,
    src: &'a str,
    lookup: &dyn Fn(&str) -> Option<String>,
    depth: usize,
) -> Option<String> {
    if depth > 32 {
        return None;
    }
    match node.ty() {
        b"interpreted_string_literal" | b"raw_string_literal" => {
            unquote_go_string(node_text(src, node))
        }
        b"identifier" => lookup(node_text(src, node)),
        b"parenthesized_expression" => {
            let child = node.children().into_iter().next()?;
            eval_go_string_node(child, src, lookup, depth + 1)
        }
        b"binary_expression" => {
            let left = node.field(b"left")?;
            let right = node.field(b"right")?;
            let op = src.get(left.end()..right.start())?;
            if strip_comments_ws(op) != "+" {
                return None;
            }
            let l = eval_go_string_node(left, src, lookup, depth + 1)?;
            let r = eval_go_string_node(right, src, lookup, depth + 1)?;
            if l.len() + r.len() > MAX_PATH_LEN {
                return None;
            }
            Some(l + &r)
        }
        _ => None,
    }
}

fn strip_comments_ws(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            _ => {
                if let Some(ch) = s[i..].chars().next() {
                    out.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
        }
    }
    out
}

fn spec_names_and_values<'a>(spec: Node, src: &'a str) -> (Vec<&'a str>, Vec<Node>) {
    let mut names = Vec::new();
    let mut values = Vec::new();
    let mut seen_list = false;
    for child in spec.children() {
        match child.ty() {
            b"comment" => {}
            b"identifier" if !seen_list => names.push(node_text(src, child)),
            b"expression_list" => {
                seen_list = true;
                values.extend(
                    child
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() != b"comment"),
                );
            }
            _ => {
                if seen_list {
                    values.push(child);
                }
            }
        }
    }
    (names, values)
}

fn param_names_and_type<'a>(param: Node, src: &'a str) -> (Vec<&'a str>, Option<&'a str>) {
    let Some(ty_node) = param.field(b"type") else {
        return (Vec::new(), None);
    };
    let names = param
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"identifier" && c.start() < ty_node.start())
        .map(|c| node_text(src, c))
        .collect();
    (names, Some(node_text(src, ty_node).trim()))
}

fn method_receiver_info<'a>(decl: Node, src: &'a str) -> (Option<&'a str>, Option<&'a str>) {
    let Some(recv_list) = decl.field(b"receiver") else {
        return (None, None);
    };
    let Some(param) = recv_list
        .children()
        .into_iter()
        .find(|c| c.ty() == b"parameter_declaration")
    else {
        return (None, None);
    };
    let (names, ty) = param_names_and_type(param, src);
    let recv_type = ty.and_then(type_base_name);
    (names.first().copied(), recv_type)
}

fn fn_key<'a>(decl: Node, src: &'a str) -> Option<(&'a str, &'a str)> {
    let name = node_text(src, decl.field(b"name")?);
    let recv_type = if decl.ty() == b"method_declaration" {
        method_receiver_info(decl, src).1.unwrap_or("")
    } else {
        ""
    };
    Some((recv_type, name))
}

fn expr_list_children(node: Node) -> Vec<Node> {
    node.children()
        .into_iter()
        .filter(|c| c.ty() != b"comment")
        .collect()
}

fn call_args(call: Node) -> Vec<Node> {
    call.field(b"arguments")
        .map(expr_list_children)
        .unwrap_or_default()
}

/// Extract `(receiver_expr, method_name)` from a `call_expression`'s function node.
fn call_target<'a>(fun: Node, src: &'a str) -> (&'a str, &'a str) {
    let text = node_text(src, fun).trim();
    text.rsplit_once('.').unwrap_or(("", text))
}

/// Extract `(receiver_node, method_name)` from a `selector_expression`.
fn split_selector<'a>(n: Node, src: &'a str) -> Option<(Node, &'a str)> {
    if n.ty() != b"selector_expression" {
        return None;
    }
    let operand = n.field(b"operand")?;
    let field = node_text(src, n.field(b"field")?);
    Some((operand, field))
}

/// Return true if `body` contains any call to `http.StripPrefix` or `<expr>.StripPrefix`.
fn body_contains_strip_prefix(body: Node, src: &str) -> bool {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if n.ty() == b"call_expression" {
            if let Some(fun) = n.field(b"function") {
                let name = node_text(src, fun).trim();
                if name == "http.StripPrefix" || name.ends_with(".StripPrefix") {
                    return true;
                }
            }
        }
        stack.extend(n.children());
    }
    false
}

/// Return true if `s` is a valid bare Go identifier.
fn is_bare_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars().enumerate().all(|(i, c)| {
            if i == 0 {
                c == '_' || unicode_ident::is_xid_start(c)
            } else {
                unicode_ident::is_xid_continue(c)
            }
        })
}

/// Unwrap any enclosing `parenthesized_expression` nodes around `node`.
fn unwrap_parens(mut node: Node) -> Node {
    while node.ty() == b"parenthesized_expression" {
        let Some(child) = node.children().into_iter().next() else {
            break;
        };
        node = child;
    }
    node
}

/// Key for a package-level function or method.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FnKey {
    recv_type: String,
    name: String,
}

impl FnKey {
    fn func(name: &str) -> Self {
        Self {
            recv_type: String::new(),
            name: name.to_owned(),
        }
    }
    fn method(recv_type: &str, name: &str) -> Self {
        Self {
            recv_type: recv_type.to_owned(),
            name: name.to_owned(),
        }
    }
}

type BindingKey = (FnKey, String);

#[derive(Clone, Debug)]
struct RouterState {
    framework: String,
    prefix: Option<String>,
    is_http: bool,
    unplaced: bool,
    /// When `Some`, this variable belongs to a returned-router factory and its
    /// routes are captured under that factory rather than emitted directly.
    factory: Option<(FnKey, usize)>,
}

#[derive(Clone, Debug)]
enum LocalRouter {
    Known(RouterState),
    Unknown,
    NotRouter,
}

#[derive(Clone)]
struct ParsedFile<'a> {
    file: &'a File,
    src: &'a str,
    root: Node,
    malformed: bool,
    imports: HashSet<&'a str>,
}

#[derive(Clone, Debug)]
struct FactoryRoute {
    rel_path: String,
    verb: Option<String>,
    handler_expr: String,
    /// Pre-resolved `(parsed_idx, symbol_idx)` captured while the factory's lexical
    /// scope and method receiver were live in Pass 3.
    resolved_handler: Option<(usize, usize)>,
    evidence_kind: &'static str,
    reg_line: usize,
    reg_end_line: usize,
    reg_fn_id: String,
    reg_file_idx: usize,
}

#[derive(Clone, Debug)]
struct FactoryChildMount {
    mount_prefix: String,
    child_key: FnKey,
}

#[derive(Clone, Debug)]
struct FactorySummary {
    file_idx: usize,
    routes: Vec<FactoryRoute>,
    child_mounts: Vec<FactoryChildMount>,
    tainted: bool,
}

#[derive(Clone, Debug)]
struct PendingFactoryMount {
    caller_file_idx: usize,
    mount_prefix: String,
    parent_prefix: String,
    parent_unplaced: bool,
    factory_key: FnKey,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_file(path: &str, content: &str) -> File {
        let mut f = File {
            path: path.into(),
            language: "Go".into(),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        };
        f.symbols = crate::symbols::records("local/unit", &f, crate::parse(&f).entities);
        f
    }

    fn resolve_files(files: Vec<(&str, &str)>) -> (Registered, Vec<Relation>) {
        let inv = Inventory {
            key: "local/unit".into(),
            files: files.into_iter().map(|(p, c)| make_file(p, c)).collect(),
            ..Default::default()
        };
        let mut rows = Vec::new();
        let reg = resolve(&inv, &mut |r| rows.push(r));
        (reg, rows)
    }

    #[test]
    fn chi_mount_uses_only_visible_direct_prefixes() {
        for target in ["api", "wrap(api)", "api.With(auth)"] {
            let (reg, rows) = resolve_files(vec![(
                "routes.go",
                &format!(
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
                ),
            )]);
            assert!(reg.failures.is_empty());
            let mut paths = rows
                .iter()
                .filter(|r| r.kind == "HANDLES_ROUTE")
                .map(|r| r.to_id.as_str());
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
        let (reg, rows) = resolve_files(vec![(
            "routes.go",
            &format!(r#"{source}http.ListenAndServe(":8080",root) }}"#),
        )]);
        assert!(reg.failures.is_empty());
        let routes: Vec<_> = rows.iter().filter(|r| r.kind == "HANDLES_ROUTE").collect();
        assert_eq!(routes.len(), 1);
        assert!(routes[0].warning_codes.is_empty());
        let (_, rows) = resolve_files(vec![(
            "routes.go",
            &format!(r#"{source}http.Handle("/", http.StripPrefix("/api",root)) }}"#),
        )]);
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
        let (reg, rows) = resolve_files(vec![("routes.go", source)]);
        assert_eq!(reg.masks["routes.go"], [(0, source.len())]);
        assert_eq!(reg.failures[0].code, "E_PARSE_ERROR");
        let routes: Vec<_> = rows.iter().filter(|r| r.kind == "HANDLES_ROUTE").collect();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].to_id, "external:route:/child");
    }

    #[test]
    fn malformed_file_without_route_hint_emits_no_route_diagnostic() {
        let source = "package example\nfunc bad(\n";
        let (reg, rows) = resolve_files(vec![("broken.go", source)]);
        assert!(reg.failures.is_empty());
        assert!(!reg.masks.contains_key("broken.go"));
        assert!(rows.is_empty());
    }

    #[test]
    fn cached_malformed_file_replays_diagnostic_and_mask() {
        use crate::incremental;
        let source = "package example\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc reg(m *http.ServeMux) { m.HandleFunc(\"/ok\", h) }\nfunc bad(\n";
        let mut inv = Inventory {
            key: "local/unit".into(),
            full: true,
            files: vec![make_file("broken.go", source)],
            ..Default::default()
        };
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv);
        let mut rows = Vec::new();
        let reg1 = resolve(&inv, &mut |r| rows.push(r));
        assert_eq!(reg1.failures.len(), 1);
        assert_eq!(reg1.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(reg1.masks["broken.go"], [(0, source.len())]);

        inv.files[0].cached = true;
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv);
        rows.clear();
        let reg2 = resolve(&inv, &mut |r| rows.push(r));
        assert!(reg2.rederived_packages.is_empty());
        assert_eq!(reg2.failures.len(), 1);
        assert_eq!(reg2.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(reg2.masks["broken.go"], [(0, source.len())]);
    }

    #[test]
    fn editing_one_file_rederives_only_its_package() {
        use crate::incremental;
        let mut inv = Inventory {
            key: "local/unit".into(),
            full: true,
            files: vec![
                make_file(
                    "pkg_a/main.go",
                    "package pkg_a\nimport \"net/http\"\nfunc main() { m := http.NewServeMux(); m.HandleFunc(\"/a\", handlerA); http.ListenAndServe(\":1\", m) }\n",
                ),
                make_file(
                    "pkg_a/handlers.go",
                    "package pkg_a\nimport \"net/http\"\nfunc handlerA(w http.ResponseWriter, r *http.Request) {}\n",
                ),
                make_file(
                    "pkg_b/main.go",
                    "package pkg_b\nimport \"net/http\"\nfunc main() { m := http.NewServeMux(); m.HandleFunc(\"/b\", handlerB); http.ListenAndServe(\":2\", m) }\n",
                ),
                make_file(
                    "pkg_b/handlers.go",
                    "package pkg_b\nimport \"net/http\"\nfunc handlerB(w http.ResponseWriter, r *http.Request) {}\n",
                ),
            ],
            ..Default::default()
        };
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv);
        let mut rows = Vec::new();
        let reg = resolve(&inv, &mut |r| rows.push(r));
        assert_eq!(
            reg.rederived_packages,
            vec![
                ("pkg_a".to_owned(), "pkg_a".to_owned()),
                ("pkg_b".to_owned(), "pkg_b".to_owned())
            ]
        );
        assert_eq!(reg.rederived.len(), 4);

        for f in &mut inv.files {
            f.cached = true;
        }
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv);
        rows.clear();
        let reg = resolve(&inv, &mut |r| rows.push(r));
        assert!(reg.rederived_packages.is_empty());
        assert!(reg.rederived.is_empty());
        assert!(rows
            .iter()
            .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id == "external:route:/a"));
        assert!(rows
            .iter()
            .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id == "external:route:/b"));
        assert!(rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.to_id.ends_with(":function:handlerA")));
        assert!(rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.to_id.ends_with(":function:handlerB")));

        let edited = "package pkg_a\nimport \"net/http\"\nfunc main() { m := http.NewServeMux(); m.HandleFunc(\"/a2\", handlerA); http.ListenAndServe(\":1\", m) }\n";
        inv.files[0].content = edited.as_bytes().to_vec();
        inv.files[0].symbols = crate::symbols::records(
            "local/unit",
            &inv.files[0],
            crate::parse(&inv.files[0]).entities,
        );
        inv.files[0].cached = false;
        inv.files[0].resolution = None;
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv);
        rows.clear();
        let reg = resolve(&inv, &mut |r| rows.push(r));
        assert_eq!(
            reg.rederived_packages,
            vec![("pkg_a".to_owned(), "pkg_a".to_owned())]
        );
        assert!(reg.rederived.contains("pkg_a/main.go"));
        assert!(reg.rederived.contains("pkg_a/handlers.go"));
        assert!(!reg.rederived.contains("pkg_b/main.go"));
        assert!(!reg.rederived.contains("pkg_b/handlers.go"));
        assert!(rows
            .iter()
            .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id == "external:route:/a2"));
        assert!(rows
            .iter()
            .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id == "external:route:/b"));
    }

    #[test]
    fn per_file_budget_isolation() {
        let a = make_file(
            "a.go",
            "package p\nimport \"net/http\"\nfunc hA(w http.ResponseWriter, r *http.Request) {}\nfunc regA() { m := http.NewServeMux(); m.HandleFunc(\"/a\", hA); http.ListenAndServe(\":1\", m) }\n",
        );
        let b = make_file(
            "b.go",
            "package p\nimport \"net/http\"\nfunc hB(w http.ResponseWriter, r *http.Request) {}\nfunc regB() { m := http.NewServeMux(); m.HandleFunc(\"/b\", hB); http.ListenAndServe(\":2\", m) }\n",
        );
        let mut reg = Registered::default();
        // Force a tiny budget that exhausts while walking both files independently.
        let out = walk::resolve_package_with_budget(&[&a, &b], &mut reg, Some(10));
        assert!(reg
            .failures
            .iter()
            .any(|d| d.file_path == "a.go" && d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"));
        assert!(reg
            .failures
            .iter()
            .any(|d| d.file_path == "b.go" && d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"));
        assert!(out.per_file[0].named.is_empty());
        assert!(out.per_file[1].named.is_empty());
        // Verify a single file exceeding budget does not poison its sibling when
        // the sibling fits within its own per-file budget.
        let big = make_file(
            "big.go",
            &format!(
                "package p\nimport \"net/http\"\nfunc regBig() {{\n{}\n}}\n",
                "m := http.NewServeMux(); _ = m\n".repeat(400)
            ),
        );
        let mut reg2 = Registered::default();
        let out2 = walk::resolve_package_with_budget(&[&big, &b], &mut reg2, Some(2500));
        assert!(reg2
            .failures
            .iter()
            .any(|d| d.file_path == "big.go" && d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"));
        assert!(!reg2.failures.iter().any(|d| d.file_path == "b.go"));
        assert!(out2.per_file[0].named.is_empty());
        assert!(out2.per_file[1]
            .named
            .iter()
            .any(|r| r.to_id == "external:route:/b"));
    }

    #[test]
    fn budget_exhausted_factory_file_emits_no_partial_routes() {
        let factory = make_file(
            "factory.go",
            &format!(
                "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc early(w http.ResponseWriter, r *http.Request) {{}}\nfunc newSub() *chi.Mux {{\n\tr := chi.NewRouter()\n\tr.Get(\"/early\", early)\n{}\n\treturn r\n}}\n",
                "\t_ = 1\n".repeat(500)
            ),
        );
        let main = make_file(
            "main.go",
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc localH(w http.ResponseWriter, r *http.Request) {}\nfunc main() { root := chi.NewRouter(); root.Mount(\"/api\", newSub()); root.Get(\"/local\", localH); http.ListenAndServe(\":8080\", root) }\n",
        );
        let mut reg = Registered::default();
        let out = walk::resolve_package_with_budget(&[&factory, &main], &mut reg, Some(2500));
        assert!(reg
            .failures
            .iter()
            .any(|d| d.file_path == "factory.go" && d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"));
        assert!(!out.per_file[1]
            .named
            .iter()
            .any(|r| r.to_id == "external:route:/api/early"));
        assert!(out.per_file[1]
            .named
            .iter()
            .any(|r| r.to_id == "external:route:/local"));
    }

    #[test]
    fn factory_diamond_expansion_is_capped() {
        let mut factories = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc leaf(w http.ResponseWriter, r *http.Request) {}\nfunc f16() *chi.Mux { r := chi.NewRouter(); r.Get(\"/end\", leaf); return r }\n",
        );
        for i in (0..16).rev() {
            factories.push_str(&format!(
                "func f{i}() *chi.Mux {{ r := chi.NewRouter(); r.Mount(\"/a\", f{}()); r.Mount(\"/b\", f{}()); r.Mount(\"/c\", f{}()); r.Mount(\"/d\", f{}()); return r }}\n",
                i + 1,
                i + 1,
                i + 1,
                i + 1
            ));
        }
        let main = "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc main() { root := chi.NewRouter(); root.Mount(\"/top\", f0()); http.ListenAndServe(\":8080\", root) }\n";
        let (reg, rows) = resolve_files(vec![("factories.go", &factories), ("main.go", main)]);
        assert_eq!(reg.failures.len(), 1, "{:?}", reg.failures);
        assert_eq!(reg.failures[0].code, "E_GO_ROUTE_BUDGET_EXCEEDED");
        assert_eq!(reg.failures[0].effect_scope, "file");
        assert_eq!(reg.failures[0].file_path, "main.go");
        assert!(
            !rows
                .iter()
                .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id.ends_with("/end")),
            "truncated diamond mount should not emit partial routes"
        );
    }

    #[test]
    fn multi_mount_factory_budget_emits_caller_file_diagnostic() {
        // Case 1: Multiple mounts in the same caller file hitting MAX_FACTORY_EXPANSIONS
        // emit one file-scoped E_GO_ROUTE_BUDGET_EXCEEDED diagnostic on that caller.
        let mut factories = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc leaf(w http.ResponseWriter, r *http.Request) {}\nfunc f5() *chi.Mux { r := chi.NewRouter(); r.Get(\"/end\", leaf); return r }\n",
        );
        for i in (0..5).rev() {
            factories.push_str(&format!(
                "func f{i}() *chi.Mux {{ r := chi.NewRouter(); r.Mount(\"/a\", f{}()); r.Mount(\"/b\", f{}()); r.Mount(\"/c\", f{}()); r.Mount(\"/d\", f{}()); return r }}\n",
                i + 1,
                i + 1,
                i + 1,
                i + 1
            ));
        }
        let main_exp = "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc main() { root := chi.NewRouter(); root.Mount(\"/m1\", f0()); root.Mount(\"/m2\", f0()); http.ListenAndServe(\":8080\", root) }\n";
        let (reg_exp, _rows_exp) =
            resolve_files(vec![("factories.go", &factories), ("main.go", main_exp)]);
        assert_eq!(reg_exp.failures.len(), 1, "{:?}", reg_exp.failures);
        assert_eq!(reg_exp.failures[0].code, "E_GO_ROUTE_BUDGET_EXCEEDED");
        assert_eq!(reg_exp.failures[0].effect_scope, "file");
        assert_eq!(reg_exp.failures[0].file_path, "main.go");

        // Case 2: Oversized mount exceeding MAX_FACTORY_EDGES does not consume total_emitted
        // for a smaller sibling mount, and reports the diagnostic on the caller file.
        let mut big = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc small() *chi.Mux { r := chi.NewRouter(); r.Get(\"/ok\", h); return r }\nfunc big() *chi.Mux {\n\tr := chi.NewRouter()\n",
        );
        for i in 0..=MAX_FACTORY_EDGES {
            big.push_str(&format!("\tr.Get(\"/r{i}\", h)\n"));
        }
        big.push_str("\treturn r\n}\n");
        let main_edge = "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc main() { root := chi.NewRouter(); root.Mount(\"/big\", big()); root.Mount(\"/small\", small()); http.ListenAndServe(\":8080\", root) }\n";
        let (reg_edge, rows_edge) =
            resolve_files(vec![("factories.go", &big), ("main.go", main_edge)]);
        assert_eq!(reg_edge.failures.len(), 1, "{:?}", reg_edge.failures);
        assert_eq!(reg_edge.failures[0].code, "E_GO_ROUTE_BUDGET_EXCEEDED");
        assert_eq!(reg_edge.failures[0].effect_scope, "file");
        assert_eq!(reg_edge.failures[0].file_path, "main.go");
        assert!(rows_edge
            .iter()
            .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id == "external:route:/small/ok"));
        assert!(!rows_edge
            .iter()
            .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id.starts_with("external:route:/big/")));
    }

    #[test]
    fn unquote_go_string_rejects_concatenated_or_unescaped_quotes() {
        assert_eq!(unquote_go_string(r#""/api/v1""#), Some("/api/v1".into()));
        assert_eq!(unquote_go_string(r#""a\"b""#), Some("a\"b".into()));
        assert_eq!(unquote_go_string("`/raw`"), Some("/raw".into()));
        assert_eq!(unquote_go_string(r#""/api" + "/v1""#), None);
        assert_eq!(unquote_go_string("`a` + `b`"), None);
    }

    #[test]
    fn package_name_parser_skips_comments_and_unicode() {
        assert_eq!(
            parse_package_name("// hi\n/* block */\npackage café"),
            Some("café")
        );
        assert_eq!(parse_package_name("\u{feff}package app\n"), Some("app"));
        assert_eq!(
            parse_package_name("\u{feff}// comment\npackage app\n"),
            Some("app")
        );
        assert_eq!(parse_package_name("package 123"), None);
        assert_eq!(parse_package_name("package _"), None);
        assert_eq!(parse_package_name("package"), None);
    }

    #[test]
    fn bom_prefixed_file_shares_package_router() {
        let router =
            "\u{feff}package app\nimport \"github.com/gin-gonic/gin\"\nvar r = gin.New()\n";
        let routes = "package app\nimport \"github.com/gin-gonic/gin\"\nfunc h(c *gin.Context) {}\nfunc main() { r.GET(\"/x\", h) }\n";
        let (_reg, rows) = resolve_files(vec![("router.go", router), ("routes.go", routes)]);
        assert!(
            rows.iter().any(|r| r.kind == "HANDLES_ROUTE"
                && r.from_id.ends_with(":h")
                && r.to_id == "external:route:/x"),
            "expected BOM-prefixed router.go to share package router r (rows: {rows:?})"
        );
    }
}
