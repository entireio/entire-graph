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

/// Fast check: skip parsing a package if no file mentions any route/mount/prefix call.
fn package_has_route_hint(files: &[&File]) -> bool {
    let hint = re!(
        r"\b(?:HandleFunc|Handle|MethodFunc|Method|GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|CONNECT|TRACE|Get|Post|Put|Patch|Delete|Head|Options|Connect|Trace|Any|All|Group|Route|Mount|PathPrefix|StripPrefix)\s*\("
    );
    files
        .iter()
        .any(|f| std::str::from_utf8(&f.content).is_ok_and(|src| hint.is_match(src)))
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
    pub failed: bool,
}

const MAX_MOUNT_DEPTH: usize = 16;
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

/// Check if an AST `call_expression` node is a `.Group(arg)` call, returning `(receiver, arg_node)`.
fn split_group_call_node(node: Node) -> Option<(Node, Node)> {
    let mut cur = node;
    while cur.ty() == b"parenthesized_expression" {
        cur = cur.children().into_iter().next()?;
    }
    if cur.ty() != b"call_expression" {
        return None;
    }
    let fun = cur.field(b"function")?;
    if fun.ty() != b"selector_expression" {
        return None;
    }
    let field = fun.field(b"field")?;
    // `src` check done by caller via node_text on field
    let _ = field;
    let recv = fun.field(b"operand")?;
    let first_arg = call_args(cur).into_iter().next()?;
    Some((recv, first_arg))
}

fn is_group_call_node(node: Node, src: &str) -> Option<(Node, Node)> {
    let (recv, arg) = split_group_call_node(node)?;
    let mut cur = node;
    while cur.ty() == b"parenthesized_expression" {
        cur = cur.children().into_iter().next()?;
    }
    let field = cur.field(b"function")?.field(b"field")?;
    (node_text(src, field) == "Group").then_some((recv, arg))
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

fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        if let Some(inner) = trimmed.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
            let mut depth = 0usize;
            let mut balanced = true;
            for ch in inner.chars() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        if depth == 0 {
                            balanced = false;
                            break;
                        }
                        depth -= 1;
                    }
                    _ => {}
                }
            }
            if balanced {
                s = inner;
                continue;
            }
        }
        return trimmed;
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

fn unquote_go_string(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() >= 2 && raw.starts_with('`') && raw.ends_with('`') {
        return Some(raw[1..raw.len() - 1].to_owned());
    }
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        if !inner.contains('\\') {
            return Some(inner.to_owned());
        }
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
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

fn eval_go_string_text(
    raw: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    depth: usize,
) -> Option<String> {
    if depth > 32 {
        return None;
    }
    let s = strip_outer_parens(raw);
    if s.is_empty() {
        return None;
    }
    if let Some(val) = unquote_go_string(s) {
        return Some(val);
    }
    if let Some(pos) = crate::edges::routes::delimiter(s, '+') {
        let left = eval_go_string_text(&s[..pos], lookup, depth + 1)?;
        let right = eval_go_string_text(&s[pos + 1..], lookup, depth + 1)?;
        if left.len() + right.len() > MAX_PATH_LEN {
            return None;
        }
        return Some(left + &right);
    }
    if s.chars().all(unicode_ident::is_xid_continue) {
        return lookup(s);
    }
    None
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
                // Skip type node before `=`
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
        .map(|a| expr_list_children(a))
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

/// Check if an expression returns a bare call to `http.StripPrefix(...)`.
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

/// Check if a node is a local `func` value or identifier returned from a function.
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
    /// When `Some`, this variable is a local alias to a returned-router factory
    /// (in a different file) rather than a root router itself.
    factory: Option<(FnKey, usize)>, // (factory_key, factory_file_idx)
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

/// Collected facts across all non-malformed files of one Go package.
struct PackageFacts<'a> {
    /// Non-type symbols indexed for handler lookup.
    funcs_by_name: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
    methods_by_type: HashMap<(&'a str, &'a str), Vec<(usize, &'a Symbol)>>,
    methods_by_name: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
    other_by_name: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
    /// Package-level struct type names (excluded from the local-type router param heuristic).
    local_structs: HashSet<&'a str>,
    /// Package-level interfaces whose methods do not resemble routers (e.g. HTTP client interfaces).
    non_router_interfaces: HashSet<&'a str>,
    /// Package-level string constants and unwritten string vars.
    pkg_consts: HashMap<String, String>,
    /// All package-level const names (including non-string consts and dupes).
    pkg_const_names: HashSet<String>,
    /// Package-level struct field routers: field_name -> framework.
    router_fields: HashMap<String, &'static str>,
    /// Struct field names excluded due to non-root type, group assignment, conflict, or taint.
    excluded_fields: HashSet<String>,
    /// Per-(struct_type, field_name) root framework (when unambiguous).
    typed_fields: HashMap<(String, String), &'static str>,
    /// Package-level router vars: var_name -> RouterState (or None if unknown/reassigned/tainted).
    pkg_routers: HashMap<String, Option<RouterState>>,
    /// Package-level `http.Client` vars.
    pkg_clients: HashSet<String>,
    /// Package-level non-router var types (struct name).
    pkg_var_types: HashMap<String, String>,
    /// Function/method return struct type names (e.g. `NewServer -> Server`).
    fn_return_types: HashMap<FnKey, String>,
    /// Package-level `http.StripPrefix` helper functions mapped to their `http.Handler` parameter indices.
    strip_helpers: HashMap<FnKey, Vec<usize>>,
    /// Function parameter names holding `*http.ServeMux` or mountable root routers.
    served: HashSet<BindingKey>,
    hidden: HashSet<BindingKey>,
    mounts: HashMap<BindingKey, (BindingKey, String)>,
    /// Package-level router vars directly served (e.g. `http.ListenAndServe(..., r)`).
    served_pkg_routers: HashSet<String>,
    hidden_pkg_routers: HashSet<String>,
    /// Returned-router factories: FnKey -> FactorySummary.
    factories: HashMap<FnKey, FactorySummary>,
    /// Mount call sites targeting a factory: `(caller_file_idx, caller_fn, parent_prefix_unplaced, mount_prefix, factory_key)`.
    factory_mounts: Vec<PendingFactoryMount>,
    /// Pending closure parameter router bindings, keyed by `func_literal` start byte in `(file_idx, byte)`.
    /// Populated during Pass 3 per file.
    fn_symbols: HashMap<FnKey, &'a Symbol>,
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

#[derive(Default)]
struct Scope<'a> {
    consts: HashMap<&'a str, Option<String>>,
    locals: HashSet<&'a str>,
    routers: HashMap<&'a str, LocalRouter>,
    var_types: HashMap<&'a str, String>,
    clients: HashSet<&'a str>,
    factory_locals: HashMap<&'a str, (FnKey, usize)>,
    /// Vars declared as `func` values or package-level funcs (not local value vars).
    param_or_var_names: HashSet<&'a str>,
}

struct ScopeStack<'a> {
    scopes: Vec<Scope<'a>>,
    method_receiver: Option<(&'a str, &'a str)>,
}

impl<'a> ScopeStack<'a> {
    fn new() -> Self {
        Self {
            scopes: vec![Scope::default()],
            method_receiver: None,
        }
    }
    fn push(&mut self) {
        self.scopes.push(Scope::default());
    }
    fn pop(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }
    fn cur(&mut self) -> &mut Scope<'a> {
        let len = self.scopes.len();
        &mut self.scopes[len - 1]
    }
    fn lookup_const(&self, name: &str, pkg_consts: &HashMap<String, String>) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if let Some(val) = s.consts.get(name) {
                return val.clone();
            }
            if s.locals.contains(name) {
                return None;
            }
        }
        pkg_consts.get(name).cloned()
    }
    fn lookup_router(&self, name: &str, pkg: &PackageFacts<'a>) -> LocalRouter {
        for s in self.scopes.iter().rev() {
            if let Some(r) = s.routers.get(name) {
                return r.clone();
            }
            if s.clients.contains(name) {
                return LocalRouter::NotRouter;
            }
            if s.locals.contains(name) {
                return LocalRouter::Unknown;
            }
        }
        if pkg.pkg_clients.contains(name) {
            return LocalRouter::NotRouter;
        }
        if let Some(maybe_r) = pkg.pkg_routers.get(name) {
            return match maybe_r {
                Some(r) if !pkg.hidden_pkg_routers.contains(name) => {
                    let mut r = r.clone();
                    if pkg.served_pkg_routers.contains(name) {
                        r.unplaced = false;
                    }
                    LocalRouter::Known(r)
                }
                _ => LocalRouter::Unknown,
            };
        }
        LocalRouter::Unknown
    }
    fn lookup_type(&self, name: &str, pkg: &PackageFacts<'a>) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if let Some(t) = s.var_types.get(name) {
                return Some(t.clone());
            }
            if s.locals.contains(name) {
                return None;
            }
        }
        pkg.pkg_var_types.get(name).cloned()
    }
    fn lookup_factory(&self, name: &str) -> Option<(FnKey, usize)> {
        for s in self.scopes.iter().rev() {
            if let Some(f) = s.factory_locals.get(name) {
                return Some(f.clone());
            }
            if s.locals.contains(name) {
                return None;
            }
        }
        None
    }
    fn is_declared(&self, name: &str, pkg: &PackageFacts<'a>) -> bool {
        self.scopes
            .iter()
            .rev()
            .any(|s| s.locals.contains(name) || s.routers.contains_key(name))
            || pkg.pkg_routers.contains_key(name)
            || pkg.pkg_var_types.contains_key(name)
    }
    fn is_local_value(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .rev()
            .any(|s| s.param_or_var_names.contains(name))
    }
    fn is_client(&self, name: &str, pkg: &PackageFacts<'a>) -> bool {
        for s in self.scopes.iter().rev() {
            if s.clients.contains(name) {
                return true;
            }
            if let Some(LocalRouter::NotRouter) = s.routers.get(name) {
                return true;
            }
            if s.locals.contains(name) {
                return false;
            }
        }
        pkg.pkg_clients.contains(name)
    }
    /// Invalidate an outer binding on `=` reassignment so exiting an inner block
    /// never resurrects a stale router or factory alias.
    fn invalidate_outer(&mut self, name: &'a str) -> bool {
        let len = self.scopes.len();
        if len <= 1 || self.scopes[len - 1].locals.contains(name) {
            return false;
        }
        for idx in (0..len - 1).rev() {
            let s = &mut self.scopes[idx];
            if s.routers.contains_key(name)
                || s.factory_locals.contains_key(name)
                || s.locals.contains(name)
            {
                s.routers.insert(name, LocalRouter::Unknown);
                s.factory_locals.remove(name);
                return true;
            }
        }
        false
    }
}

impl<'a> PackageFacts<'a> {
    fn mounted_path(&self, mut binding: BindingKey) -> Option<String> {
        let mut path = String::new();
        let mut seen = HashSet::new();
        while let Some((parent, prefix)) = self.mounts.get(&binding) {
            if !seen.insert(binding.clone())
                || self.hidden.contains(&binding)
                || prefix.len() + path.len() > MAX_PATH_LEN
            {
                return None;
            }
            path = crate::edges::routes::join(prefix, &path);
            binding = parent.clone();
        }
        (!self.hidden.contains(&binding)).then_some(path)
    }

    fn resolve_handler(
        &self,
        file_idx: usize,
        imports: &HashSet<&str>,
        scopes: &ScopeStack<'a>,
        h: &str,
    ) -> Option<&'a Symbol> {
        let h = h.trim();
        if h.is_empty() {
            return None;
        }
        if let Some((recv, member)) = h.split_once('.') {
            // Never resolve a selector on an imported package alias to a local symbol.
            if imports.contains(recv) {
                return None;
            }
            // Typed receiver lookup only for the enclosing method receiver (e.g.
            // `func (s *Server) routes() { s.Mux.Get("/readyz", s.ready) }`). Plain
            // parameter selectors fall through to the uniqueness check so ambiguous
            // methods across structs (e.g. `apiHandlers.ShowUser` vs
            // `adminHandlers.ShowUser`) remain skipped.
            if let Some((recv_ident, recv_ty)) = scopes.method_receiver {
                if recv == recv_ident {
                    if let Some(cands) = self.methods_by_type.get(&(recv_ty, member)) {
                        if let Some((_, s)) = cands.iter().find(|(i, _)| *i == file_idx) {
                            return Some(*s);
                        }
                        if cands.len() == 1 {
                            return Some(cands[0].1);
                        }
                    }
                }
            }
            // Fallback: unique method in the same file, then unique in the package.
            if let Some(cands) = self.methods_by_name.get(member) {
                let same: Vec<_> = cands.iter().filter(|(i, _)| *i == file_idx).collect();
                if same.len() == 1 {
                    return Some(same[0].1);
                }
                if same.is_empty() && cands.len() == 1 {
                    return Some(cands[0].1);
                }
            }
            // Fallback: qualified_name match in the package (e.g. `Server.ready`).
            if let Some(cands) = self.other_by_name.get(h) {
                if cands.len() == 1 {
                    return Some(cands[0].1);
                }
            }
            return None;
        }
        // Bare identifier: a local variable or parameter shadows package functions.
        if scopes.is_local_value(h) {
            return None;
        }
        if let Some(cands) = self.funcs_by_name.get(h) {
            if let Some((_, s)) = cands.iter().find(|(i, _)| *i == file_idx) {
                return Some(*s);
            }
            if cands.len() == 1 {
                return Some(cands[0].1);
            }
        }
        if let Some(cands) = self.other_by_name.get(h) {
            if let Some((_, s)) = cands.iter().find(|(i, _)| *i == file_idx) {
                return Some(*s);
            }
            if cands.len() == 1 {
                return Some(cands[0].1);
            }
        }
        None
    }

    fn resolve_handler_idx(
        &self,
        parsed: &[ParsedFile<'a>],
        file_idx: usize,
        imports: &HashSet<&str>,
        scopes: &ScopeStack<'a>,
        h: &str,
    ) -> Option<(usize, usize)> {
        let sym = self.resolve_handler(file_idx, imports, scopes, h)?;
        for (pidx, pf) in parsed.iter().enumerate() {
            if let Some(sidx) = pf.file.symbols.iter().position(|s| s.id == sym.id) {
                return Some((pidx, sidx));
            }
        }
        None
    }

    fn resolve_factory_key(
        &self,
        callee: Node,
        src: &str,
        scopes: &ScopeStack<'a>,
    ) -> Option<FnKey> {
        match callee.ty() {
            b"identifier" => {
                let name = node_text(src, callee);
                let key = FnKey::func(name);
                self.factories.contains_key(&key).then_some(key)
            }
            b"selector_expression" => {
                let (operand, method) = split_selector(callee, src)?;
                let recv_type = match operand.ty() {
                    b"composite_literal" => {
                        let t = node_text(src, operand.field(b"type")?);
                        type_base_name(t)?.to_owned()
                    }
                    b"identifier" => scopes.lookup_type(node_text(src, operand), self)?,
                    _ => return None,
                };
                let key = FnKey::method(&recv_type, method);
                self.factories.contains_key(&key).then_some(key)
            }
            _ => None,
        }
    }
}

fn collect_imports<'a>(root: Node, src: &'a str) -> HashSet<&'a str> {
    let mut imports = HashSet::new();
    for child in root.children() {
        if child.ty() != b"import_declaration" {
            continue;
        }
        let mut stack = vec![child];
        while let Some(n) = stack.pop() {
            if n.ty() == b"import_spec" {
                if let Some(alias) = n.field(b"name") {
                    let a = node_text(src, alias);
                    if a != "_" && a != "." {
                        imports.insert(a);
                    }
                } else if let Some(path) = n.field(b"path") {
                    if let Some(unquoted) = node_text(src, path)
                        .trim()
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                    {
                        if let Some(last) = unquoted.rsplit('/').next() {
                            // Strip major version suffix like `/v5`
                            let alias = if last.starts_with('v')
                                && last.len() > 1
                                && last[1..].bytes().all(|b| b.is_ascii_digit())
                            {
                                unquoted.rsplit('/').nth(1).unwrap_or(last)
                            } else {
                                last
                            };
                            imports.insert(alias);
                        }
                    }
                }
            } else {
                stack.extend(n.children());
            }
        }
    }
    imports
}

fn charge_budget(
    budget: &mut usize,
    steps: usize,
    file_path: &str,
    src_len: usize,
    reg: &mut Registered,
) -> bool {
    let Some(left) = budget.checked_sub(steps) else {
        reg.masks.insert(file_path.to_owned(), vec![(0, src_len)]);
        reg.failures.push(Diagnostic {
            code: "E_GO_ROUTE_BUDGET_EXCEEDED".into(),
            severity: "warning".into(),
            file_path: file_path.to_owned(),
            effect_on_semantic_completeness: "Go route analysis exceeded its work budget; HANDLES_ROUTE relations and literal fallback omitted for this file".into(),
            effect_scope: "file".into(),
            detail: "Scoped Go receiver and middleware resolution exhausted its bounded step budget".into(),
            ..Default::default()
        });
        return false;
    };
    *budget = left;
    true
}

fn call_edge(
    from_id: &str,
    to: &Symbol,
    reg_file: &str,
    reg_line: usize,
    handler_expr: &str,
) -> Relation {
    let same = reg_file == to.file_path;
    Relation {
        from_id: from_id.to_owned(),
        to_id: to.id.clone(),
        kind: "CALLS".into(),
        confidence: 0.86,
        reason: CALL_REASON.into(),
        relation_scope: if same { "file" } else { "module" }.into(),
        resolution: if same { "exact" } else { "package" }.into(),
        target_kind: "symbol".into(),
        evidence: vec![Evidence::new(
            "go_route_handler_call",
            reg_file,
            reg_line,
            reg_line,
            handler_expr,
        )],
        ..Default::default()
    }
}

fn enclosing_symbol<'a>(file: &'a File, line: usize) -> Option<&'a Symbol> {
    file.symbols
        .iter()
        .filter(|s| {
            matches!(s.kind.as_str(), "function" | "method" | "variable")
                && s.start_line <= line
                && s.end_line >= line
        })
        .min_by_key(|s| s.end_line - s.start_line)
}

/// Return the parameter indices of a Go function/method whose type is `http.Handler`.
fn handler_param_indices(decl: Node, src: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(params) = decl.field(b"parameters") else {
        return out;
    };
    let mut slot = 0;
    for p in params
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"parameter_declaration")
    {
        let (names, ty) = param_names_and_type(p, src);
        if ty.is_some_and(|t| t.trim() == "http.Handler") {
            for i in 0..names.len().max(1) {
                out.push(slot + i);
            }
        }
        slot += names.len().max(1);
    }
    out
}

fn fact_is_shadowed(scopes: &[HashSet<&str>], name: &str) -> bool {
    scopes.iter().rev().any(|s| s.contains(name))
}

fn is_safe_pkg_router_call(fun_text: &str) -> bool {
    if matches!(
        fun_text,
        "http.ListenAndServe"
            | "http.ListenAndServeTLS"
            | "http.Serve"
            | "httptest.NewServer"
            | "httptest.NewTLSServer"
            | "httptest.NewUnstartedServer"
    ) {
        return true;
    }
    if let Some((_, m)) = fun_text.rsplit_once('.') {
        if matches!(m, "Run" | "Start" | "Listen" | "ServeHTTP") {
            return true;
        }
    }
    false
}

/// Collect package-level declarations, field router rules, package router vars,
/// placements, strip helpers, and returned-router factory stubs across all
/// non-malformed files in the package.
fn build_package_facts<'a>(parsed: &[ParsedFile<'a>]) -> PackageFacts<'a> {
    let mut facts = PackageFacts {
        funcs_by_name: HashMap::new(),
        methods_by_type: HashMap::new(),
        methods_by_name: HashMap::new(),
        other_by_name: HashMap::new(),
        local_structs: HashSet::new(),
        non_router_interfaces: HashSet::new(),
        pkg_consts: HashMap::new(),
        pkg_const_names: HashSet::new(),
        router_fields: HashMap::new(),
        excluded_fields: HashSet::new(),
        typed_fields: HashMap::new(),
        pkg_routers: HashMap::new(),
        pkg_clients: HashSet::new(),
        pkg_var_types: HashMap::new(),
        fn_return_types: HashMap::new(),
        strip_helpers: HashMap::new(),
        served: HashSet::new(),
        hidden: HashSet::new(),
        mounts: HashMap::new(),
        served_pkg_routers: HashSet::new(),
        hidden_pkg_routers: HashSet::new(),
        factories: HashMap::new(),
        factory_mounts: Vec::new(),
        fn_symbols: HashMap::new(),
    };

    // 1. Index handler symbols across all files in the package (including malformed
    //    files' extracted symbols so a valid sibling file can still target them).
    for (idx, pf) in parsed.iter().enumerate() {
        for s in &pf.file.symbols {
            if matches!(
                s.kind.as_str(),
                "type" | "interface" | "struct" | "class" | "field"
            ) {
                continue;
            }
            if s.kind == "function" {
                facts
                    .funcs_by_name
                    .entry(&s.name)
                    .or_default()
                    .push((idx, s));
            } else if s.kind == "method" {
                facts
                    .methods_by_name
                    .entry(&s.name)
                    .or_default()
                    .push((idx, s));
                if let Some((ty, m)) = s.qualified_name.split_once('.') {
                    facts
                        .methods_by_type
                        .entry((ty, m))
                        .or_default()
                        .push((idx, s));
                }
            } else {
                facts
                    .other_by_name
                    .entry(&s.name)
                    .or_default()
                    .push((idx, s));
            }
            if !s.qualified_name.is_empty() {
                facts
                    .other_by_name
                    .entry(&s.qualified_name)
                    .or_default()
                    .push((idx, s));
            }
        }
    }

    // 2. Collect top-level declarations from all non-malformed files.
    let mut const_raw: Vec<(String, String)> = Vec::new();
    let mut const_seen: HashMap<String, usize> = HashMap::new();
    let mut var_str_raw: Vec<(String, String)> = Vec::new();
    let mut var_str_seen: HashMap<String, usize> = HashMap::new();
    let mut var_names: HashSet<String> = HashSet::new();
    let mut pkg_router_raw: Vec<(String, String)> = Vec::new(); // (name, rhs)
    let mut pkg_router_seen: HashMap<String, usize> = HashMap::new();
    let mut var_written: HashSet<String> = HashSet::new();
    let mut field_candidates: Vec<(Option<String>, String, Option<&'static str>)> = Vec::new();
    let mut fn_return_router: HashMap<FnKey, usize> = HashMap::new();

    for (idx, pf) in parsed.iter().enumerate() {
        if pf.malformed {
            continue;
        }
        let src = pf.src;
        for decl in pf.root.children() {
            match decl.ty() {
                b"type_declaration" => {
                    for spec in decl.children() {
                        if spec.ty() != b"type_spec" {
                            continue;
                        }
                        if let Some(name) = spec.field(b"name").map(|n| node_text(src, n)) {
                            if let Some(ty) = spec.field(b"type") {
                                if ty.ty() == b"interface_type"
                                    && interface_looks_non_router(ty, src)
                                {
                                    facts.non_router_interfaces.insert(name);
                                } else if ty.ty() == b"struct_type" {
                                    facts.local_structs.insert(name);
                                    if let Some(flist) = ty
                                        .children()
                                        .into_iter()
                                        .find(|c| c.ty() == b"field_declaration_list")
                                    {
                                        for fd in flist.children() {
                                            if fd.ty() != b"field_declaration" {
                                                continue;
                                            }
                                            let Some(ftype) = fd.field(b"type") else {
                                                continue;
                                            };
                                            let fw = root_framework_for_type(node_text(src, ftype));
                                            for child in fd.children() {
                                                if child.ty() == b"field_identifier"
                                                    && child.start() < ftype.start()
                                                {
                                                    let fname = node_text(src, child).to_owned();
                                                    field_candidates.push((
                                                        Some(name.to_owned()),
                                                        fname,
                                                        fw,
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                b"const_declaration" => {
                    for spec in decl.children() {
                        if spec.ty() != b"const_spec" {
                            continue;
                        }
                        let (names, values) = spec_names_and_values(spec, src);
                        for (i, name) in names.into_iter().enumerate() {
                            facts.pkg_const_names.insert(name.to_owned());
                            *const_seen.entry(name.to_owned()).or_insert(0) += 1;
                            if let Some(val) = values.get(i) {
                                const_raw.push((name.to_owned(), node_text(src, *val).to_owned()));
                            }
                        }
                    }
                }
                b"var_declaration" => {
                    for spec in decl.children() {
                        if spec.ty() != b"var_spec" {
                            continue;
                        }
                        let (names, values) = spec_names_and_values(spec, src);
                        let declared_type = spec.field(b"type").map(|t| node_text(src, t).trim());
                        for (i, name) in names.into_iter().enumerate() {
                            var_names.insert(name.to_owned());
                            if let Some(t) = declared_type {
                                if t.trim_start_matches('*').trim() == "http.Client" {
                                    facts.pkg_clients.insert(name.to_owned());
                                } else if root_framework_for_type(t).is_some() {
                                    if values.get(i).is_none() {
                                        // Uninitialized package router var (e.g. `var r *gin.Engine`)
                                        *pkg_router_seen.entry(name.to_owned()).or_insert(0) += 1;
                                        facts.pkg_routers.insert(name.to_owned(), None);
                                    }
                                } else if let Some(base) = type_base_name(t) {
                                    facts.pkg_var_types.insert(name.to_owned(), base.to_owned());
                                }
                            }
                            if let Some(val) = values.get(i) {
                                let rhs = node_text(src, *val).trim();
                                let rhs_clean = strip_outer_parens(rhs);
                                let rhs_no_amp = rhs_clean
                                    .strip_prefix('&')
                                    .map(str::trim)
                                    .unwrap_or(rhs_clean);
                                if rhs_no_amp.starts_with("http.Client{") {
                                    facts.pkg_clients.insert(name.to_owned());
                                } else if constructor_framework_node(*val, src).is_some()
                                    || is_group_call_node(*val, src).is_some()
                                    || rhs.contains(".PathPrefix(")
                                {
                                    *pkg_router_seen.entry(name.to_owned()).or_insert(0) += 1;
                                    pkg_router_raw.push((name.to_owned(), rhs.to_owned()));
                                } else if let Some(base) = val
                                    .children()
                                    .first()
                                    .filter(|_| {
                                        val.ty() == b"unary_expression"
                                            || val.ty() == b"composite_literal"
                                    })
                                    .and_then(|_| {
                                        let lit = if val.ty() == b"unary_expression" {
                                            val.field(b"operand")?
                                        } else {
                                            *val
                                        };
                                        if lit.ty() == b"composite_literal" {
                                            lit.field(b"type")
                                                .and_then(|t| type_base_name(node_text(src, t)))
                                        } else {
                                            None
                                        }
                                    })
                                {
                                    facts.pkg_var_types.insert(name.to_owned(), base.to_owned());
                                }
                                *var_str_seen.entry(name.to_owned()).or_insert(0) += 1;
                                var_str_raw.push((name.to_owned(), rhs.to_owned()));
                            }
                        }
                    }
                }
                b"function_declaration" | b"method_declaration" => {
                    if let Some((recv_ty, name)) = fn_key(decl, src) {
                        let key = if recv_ty.is_empty() {
                            FnKey::func(name)
                        } else {
                            FnKey::method(recv_ty, name)
                        };
                        let line = unsafe { ts_node_start_point(decl).row } as usize + 1;
                        if let Some(sym) = pf.file.symbols.iter().find(|s| {
                            s.name == name
                                && s.start_line <= line
                                && s.end_line >= line
                                && matches!(s.kind.as_str(), "function" | "method")
                        }) {
                            facts.fn_symbols.insert(key.clone(), sym);
                        }
                        if let Some(result) = decl.field(b"result") {
                            let rt = node_text(src, result).trim();
                            if let Some(base) = type_base_name(rt) {
                                facts.fn_return_types.insert(key.clone(), base.to_owned());
                            }
                            if root_framework_for_type(rt).is_some()
                                || matches!(rt, "chi.Router" | "fiber.Router" | "http.Handler")
                            {
                                fn_return_router.insert(key.clone(), idx);
                            }
                        }
                        if let Some(body) = decl.field(b"body") {
                            // Detect same-package `http.StripPrefix` helper functions and record
                            // the exact `http.Handler` parameter indices (supporting multi-arg
                            // helpers like `func strip(prefix string, h http.Handler)`).
                            if body_contains_strip_prefix(body, src) {
                                let handler_indices = handler_param_indices(decl, src);
                                if !handler_indices.is_empty() {
                                    facts.strip_helpers.insert(key, handler_indices);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // 3. Resolve package-level string constants (fixed point, reject duplicates/cycles).
    let const_dupes: HashSet<String> = const_seen
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| k)
        .collect();
    for _ in 0..16 {
        let mut changed = false;
        for (name, rhs) in &const_raw {
            if const_dupes.contains(name) || facts.pkg_consts.contains_key(name) {
                continue;
            }
            if let Some(val) = eval_go_string_text(rhs, &|id| facts.pkg_consts.get(id).cloned(), 0)
            {
                facts.pkg_consts.insert(name.clone(), val);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // 4. Scan function/method bodies across package for:
    //    - writes/addresses to package vars (constants and router vars)
    //    - constructor/group assignments to struct fields
    //    - field taints (`StripPrefix`, `Mount`, `Use(...StripPrefix...)`)
    //    - `pkg_var_types` from `var s = NewServer()` (resolved after `fn_return_types`)
    for (name, rhs) in &var_str_raw {
        if let Some(call_name) = rhs.split_once('(').map(|(c, _)| c.trim()) {
            let key = FnKey::func(call_name);
            if let Some(ty) = facts.fn_return_types.get(&key) {
                facts.pkg_var_types.insert(name.clone(), ty.clone());
            }
        }
    }

    // Track transitive strip helpers (a function returning strip1(h)).
    for _ in 0..8 {
        let mut changed = false;
        for pf in parsed {
            if pf.malformed {
                continue;
            }
            let src = pf.src;
            for decl in pf.root.children() {
                if !matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
                    continue;
                }
                let Some((recv_ty, name)) = fn_key(decl, src) else {
                    continue;
                };
                let key = if recv_ty.is_empty() {
                    FnKey::func(name)
                } else {
                    FnKey::method(recv_ty, name)
                };
                if facts.strip_helpers.contains_key(&key) {
                    continue;
                }
                let Some(body) = decl.field(b"body") else {
                    continue;
                };
                let mut stack = vec![body];
                while let Some(n) = stack.pop() {
                    if n.ty() == b"call_expression" {
                        if let Some(fun) = n.field(b"function") {
                            let cname = node_text(src, fun).trim();
                            if facts.strip_helpers.contains_key(&FnKey::func(cname)) {
                                let handler_indices = handler_param_indices(decl, src);
                                if !handler_indices.is_empty() {
                                    facts.strip_helpers.insert(key.clone(), handler_indices);
                                    changed = true;
                                }
                                break;
                            }
                        }
                    }
                    stack.extend(n.children());
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut parameters: HashMap<(FnKey, usize), String> = HashMap::new();
    let mut forwarded: HashMap<BindingKey, Vec<BindingKey>> = HashMap::new();
    let mut param_sources: HashMap<BindingKey, BindingKey> = HashMap::new();

    for pf in parsed {
        if pf.malformed {
            continue;
        }
        let src = pf.src;
        for decl in pf.root.children() {
            if !matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
                continue;
            }
            let Some((recv_ty, fname)) = fn_key(decl, src) else {
                continue;
            };
            let fkey = if recv_ty.is_empty() {
                FnKey::func(fname)
            } else {
                FnKey::method(recv_ty, fname)
            };
            if decl.ty() == b"function_declaration" {
                if let Some(params) = decl.field(b"parameters") {
                    let mut slot = 0;
                    for p in params
                        .children()
                        .into_iter()
                        .filter(|n| n.ty() == b"parameter_declaration")
                    {
                        let (names, ty) = param_names_and_type(p, src);
                        if let Some(t) = ty {
                            if t.trim_start_matches('*').trim() == "http.ServeMux"
                                || t.trim_start_matches('*').trim() == "fiber.App"
                                || t.trim_start_matches('*').trim() == "chi.Mux"
                            {
                                for (i, pname) in names.iter().enumerate() {
                                    parameters
                                        .insert((fkey.clone(), slot + i), (*pname).to_owned());
                                }
                            }
                        }
                        slot += names.len().max(1);
                    }
                }
            }

            let Some(body) = decl.field(b"body") else {
                continue;
            };
            let pkg_router_names: HashSet<String> = pkg_router_raw
                .iter()
                .map(|(n, _)| n.clone())
                .chain(facts.pkg_routers.keys().cloned())
                .collect();
            let mut fact_scopes: Vec<HashSet<&str>> = vec![HashSet::new()];
            let mut strip_mw_scopes: Vec<HashSet<&str>> = vec![HashSet::new()];
            if let (Some(rname), _) = method_receiver_info(decl, src) {
                fact_scopes[0].insert(rname);
            }
            if let Some(params) = decl.field(b"parameters") {
                for p in params
                    .children()
                    .into_iter()
                    .filter(|n| n.ty() == b"parameter_declaration")
                {
                    for pname in param_names_and_type(p, src).0 {
                        fact_scopes[0].insert(pname);
                    }
                }
            }
            enum FactStep {
                Enter(Node),
                AfterDecl(Node),
                ExitScope,
            }
            let mut stack = vec![FactStep::Enter(body)];
            while let Some(step) = stack.pop() {
                match step {
                    FactStep::ExitScope => {
                        if fact_scopes.len() > 1 {
                            fact_scopes.pop();
                            strip_mw_scopes.pop();
                        }
                    }
                    FactStep::AfterDecl(n) => match n.ty() {
                        b"short_var_declaration" => {
                            if let Some(left) = n.field(b"left") {
                                let rhs_nodes = n
                                    .field(b"right")
                                    .map(expr_list_children)
                                    .unwrap_or_default();
                                for (i, lhs) in expr_list_children(left).into_iter().enumerate() {
                                    if lhs.ty() == b"identifier" {
                                        let name = node_text(src, lhs);
                                        if let Some(cur) = fact_scopes.last_mut() {
                                            cur.insert(name);
                                        }
                                        if let Some(cur_mw) = strip_mw_scopes.last_mut() {
                                            if rhs_nodes.get(i).is_some_and(|r| {
                                                r.ty() == b"func_literal"
                                                    && body_contains_strip_prefix(*r, src)
                                            }) {
                                                cur_mw.insert(name);
                                            } else {
                                                cur_mw.remove(name);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        b"var_spec" | b"const_spec" => {
                            let (names, values) = spec_names_and_values(n, src);
                            for (i, name) in names.into_iter().enumerate() {
                                if let Some(cur) = fact_scopes.last_mut() {
                                    cur.insert(name);
                                }
                                if let Some(cur_mw) = strip_mw_scopes.last_mut() {
                                    if n.ty() == b"var_spec"
                                        && values.get(i).is_some_and(|r| {
                                            r.ty() == b"func_literal"
                                                && body_contains_strip_prefix(*r, src)
                                        })
                                    {
                                        cur_mw.insert(name);
                                    } else {
                                        cur_mw.remove(name);
                                    }
                                }
                            }
                        }
                        b"range_clause" | b"receive_statement" => {
                            let op = src
                                .get(
                                    n.field(b"left").map_or(n.start(), |l| l.end())
                                        ..n.field(b"right").map_or(n.end(), |r| r.start()),
                                )
                                .unwrap_or("");
                            if let Some(left) = n.field(b"left") {
                                if op.contains(":=") {
                                    for lhs in expr_list_children(left) {
                                        if lhs.ty() == b"identifier" {
                                            if let Some(cur) = fact_scopes.last_mut() {
                                                cur.insert(node_text(src, lhs));
                                            }
                                        }
                                    }
                                } else {
                                    for lhs in expr_list_children(left) {
                                        if lhs.ty() == b"identifier" {
                                            let id = node_text(src, lhs);
                                            if !fact_is_shadowed(&fact_scopes, id)
                                                && var_names.contains(id)
                                            {
                                                var_written.insert(id.to_owned());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        b"type_switch_statement" => {
                            if let Some(alias) = n.field(b"alias") {
                                for lhs in expr_list_children(alias) {
                                    if lhs.ty() == b"identifier" {
                                        if let Some(cur) = fact_scopes.last_mut() {
                                            cur.insert(node_text(src, lhs));
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    },
                    FactStep::Enter(n) => {
                        let enters_scope = matches!(
                            n.ty(),
                            b"block"
                                | b"if_statement"
                                | b"for_statement"
                                | b"expression_switch_statement"
                                | b"type_switch_statement"
                                | b"select_statement"
                                | b"communication_case"
                                | b"expression_case"
                                | b"default_case"
                                | b"func_literal"
                        );
                        if enters_scope {
                            fact_scopes.push(HashSet::new());
                            strip_mw_scopes.push(HashSet::new());
                            stack.push(FactStep::ExitScope);
                        }
                        if n.ty() == b"parameter_declaration" {
                            for pname in param_names_and_type(n, src).0 {
                                if let Some(cur) = fact_scopes.last_mut() {
                                    cur.insert(pname);
                                }
                            }
                        }
                        match n.ty() {
                            b"assignment_statement" => {
                                if let Some(left) = n.field(b"left") {
                                    let rhs_nodes = n
                                        .field(b"right")
                                        .map(expr_list_children)
                                        .unwrap_or_default();
                                    for (i, lhs) in expr_list_children(left).into_iter().enumerate()
                                    {
                                        if lhs.ty() == b"identifier" {
                                            let id = node_text(src, lhs);
                                            if !fact_is_shadowed(&fact_scopes, id)
                                                && var_names.contains(id)
                                            {
                                                var_written.insert(id.to_owned());
                                            }
                                            // Track reassignment of middleware closures.
                                            let is_strip = rhs_nodes.get(i).is_some_and(|r| {
                                                r.ty() == b"func_literal"
                                                    && body_contains_strip_prefix(*r, src)
                                            });
                                            for scope_mw in strip_mw_scopes.iter_mut().rev() {
                                                if scope_mw.contains(id) {
                                                    if !is_strip {
                                                        scope_mw.remove(id);
                                                    }
                                                    break;
                                                }
                                            }
                                            if is_strip {
                                                if let Some(cur_mw) = strip_mw_scopes.last_mut() {
                                                    cur_mw.insert(id);
                                                }
                                            }
                                        } else if lhs.ty() == b"selector_expression" {
                                            if let Some(field) = lhs.field(b"field") {
                                                let fname = node_text(src, field).to_owned();
                                                if let Some(rhs) = rhs_nodes.get(i) {
                                                    let rhs_text = node_text(src, *rhs).trim();
                                                    if let Some(fw) =
                                                        constructor_framework_node(*rhs, src)
                                                    {
                                                        field_candidates.push((
                                                            None,
                                                            fname,
                                                            Some(fw),
                                                        ));
                                                    } else if is_group_call_node(*rhs, src)
                                                        .is_some()
                                                        || rhs_text.contains(".Subrouter(")
                                                        || rhs_text.contains(".PathPrefix(")
                                                        || rhs_text.contains(".Route(")
                                                    {
                                                        facts.excluded_fields.insert(fname);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            b"inc_dec_statement" => {
                                for child in n.children() {
                                    if child.ty() == b"identifier" {
                                        let id = node_text(src, child);
                                        if !fact_is_shadowed(&fact_scopes, id)
                                            && var_names.contains(id)
                                        {
                                            var_written.insert(id.to_owned());
                                        }
                                    }
                                }
                            }
                            b"unary_expression" => {
                                let op = src
                                    .get(
                                        n.start()
                                            ..n.field(b"operand").map_or(n.start(), |o| o.start()),
                                    )
                                    .map(str::trim)
                                    .unwrap_or("");
                                if op == "&" {
                                    if let Some(operand) = n.field(b"operand") {
                                        if operand.ty() == b"identifier" {
                                            let id = node_text(src, operand);
                                            if !fact_is_shadowed(&fact_scopes, id)
                                                && var_names.contains(id)
                                            {
                                                var_written.insert(id.to_owned());
                                            }
                                        }
                                    }
                                }
                            }
                            b"call_expression" => {
                                if let Some(fun) = n.field(b"function") {
                                    let fun_text = node_text(src, fun).trim();
                                    let args = call_args(n);
                                    if fun_text == "http.StripPrefix" {
                                        if let Some(&target) = args.last() {
                                            mark_hidden_target_scoped(
                                                target,
                                                src,
                                                &fkey,
                                                &mut facts,
                                                &fact_scopes,
                                            );
                                        }
                                    } else if let Some(handler_indices) =
                                        facts.strip_helpers.get(&FnKey::func(fun_text)).cloned()
                                    {
                                        for hidx in handler_indices {
                                            if let Some(&target) = args.get(hidx) {
                                                mark_hidden_target_scoped(
                                                    target,
                                                    src,
                                                    &fkey,
                                                    &mut facts,
                                                    &fact_scopes,
                                                );
                                            }
                                        }
                                    } else if matches!(
                                        fun_text,
                                        "http.ListenAndServe"
                                            | "http.ListenAndServeTLS"
                                            | "http.Serve"
                                            | "httptest.NewServer"
                                            | "httptest.NewTLSServer"
                                            | "httptest.NewUnstartedServer"
                                    ) {
                                        if let Some(&target) = args.last() {
                                            let ttext = node_text(src, target).trim();
                                            if is_bare_ident(ttext) {
                                                facts
                                                    .served
                                                    .insert((fkey.clone(), ttext.to_owned()));
                                                if !fact_is_shadowed(&fact_scopes, ttext)
                                                    && var_names.contains(ttext)
                                                {
                                                    facts
                                                        .served_pkg_routers
                                                        .insert(ttext.to_owned());
                                                }
                                            }
                                        }
                                    } else if let Some(parent) = fun_text.strip_suffix(".Use") {
                                        let is_strip_mw = args.iter().any(|a| {
                                            (a.ty() == b"func_literal"
                                                && body_contains_strip_prefix(*a, src))
                                                || (a.ty() == b"identifier" && {
                                                    let aname = node_text(src, *a);
                                                    facts
                                                        .strip_helpers
                                                        .contains_key(&FnKey::func(aname))
                                                        || fact_is_shadowed(&strip_mw_scopes, aname)
                                                })
                                        });
                                        if is_strip_mw {
                                            if let Some((_, field)) = parent.rsplit_once('.') {
                                                facts.excluded_fields.insert(field.to_owned());
                                            } else if is_bare_ident(parent) {
                                                facts
                                                    .hidden
                                                    .insert((fkey.clone(), parent.to_owned()));
                                                if !fact_is_shadowed(&fact_scopes, parent)
                                                    && var_names.contains(parent)
                                                {
                                                    facts
                                                        .hidden_pkg_routers
                                                        .insert(parent.to_owned());
                                                }
                                            }
                                        }
                                    } else if let Some(parent) =
                                        fun_text.strip_suffix(".Mount").filter(|_| args.len() == 2)
                                    {
                                        let target = args[1];
                                        if target.ty() == b"identifier" {
                                            let tname = node_text(src, target);
                                            let key = (fkey.clone(), tname.to_owned());
                                            if !fact_is_shadowed(&fact_scopes, tname)
                                                && pkg_router_names.contains(tname)
                                            {
                                                facts.hidden_pkg_routers.insert(tname.to_owned());
                                            }
                                            if let Some(prefix) = eval_go_string_node(
                                                args[0],
                                                src,
                                                &|id| facts.pkg_consts.get(id).cloned(),
                                                0,
                                            )
                                            .filter(|p| p.starts_with('/'))
                                            {
                                                let mount =
                                                    ((fkey.clone(), parent.to_owned()), prefix);
                                                if facts
                                                    .mounts
                                                    .insert(key.clone(), mount.clone())
                                                    .is_some_and(|prev| prev != mount)
                                                {
                                                    facts.hidden.insert(key);
                                                }
                                            } else {
                                                facts.hidden.insert(key);
                                            }
                                        } else if target.ty() == b"selector_expression" {
                                            if let Some(field) = target.field(b"field") {
                                                facts
                                                    .excluded_fields
                                                    .insert(node_text(src, field).to_owned());
                                            }
                                        } else {
                                            hide_wrapped_target(
                                                target,
                                                src,
                                                &fkey,
                                                &mut facts.hidden,
                                            );
                                            hide_wrapped_pkg_routers(
                                                target,
                                                src,
                                                &pkg_router_names,
                                                &fact_scopes,
                                                &mut facts.hidden_pkg_routers,
                                            );
                                        }
                                    } else if let Some((_, m)) = fun_text.rsplit_once('.') {
                                        if matches!(m, "Run" | "Start" | "Listen") {
                                            if let Some(recv) =
                                                fun_text.rsplit_once('.').map(|(r, _)| r)
                                            {
                                                if is_bare_ident(recv) {
                                                    facts
                                                        .served
                                                        .insert((fkey.clone(), recv.to_owned()));
                                                    if !fact_is_shadowed(&fact_scopes, recv)
                                                        && var_names.contains(recv)
                                                    {
                                                        facts
                                                            .served_pkg_routers
                                                            .insert(recv.to_owned());
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    // Any package-level router var passed as an argument to a
                                    // non-serving call escapes (e.g. `wrap(mux)`,
                                    // `mountUnderSecretPrefix(r)`). Omit its bare paths.
                                    if !is_safe_pkg_router_call(fun_text)
                                        && fun_text.strip_suffix(".Use").is_none()
                                        && fun_text.strip_suffix(".Group").is_none()
                                    {
                                        for arg in &args {
                                            if arg.ty() == b"identifier" {
                                                let aname = node_text(src, *arg);
                                                if !fact_is_shadowed(&fact_scopes, aname)
                                                    && pkg_router_names.contains(aname)
                                                {
                                                    facts
                                                        .hidden_pkg_routers
                                                        .insert(aname.to_owned());
                                                }
                                            }
                                        }
                                    }
                                    if !parameters.is_empty() {
                                        let callee_key = FnKey::func(fun_text);
                                        for (i, arg) in args.into_iter().enumerate() {
                                            let Some(param) =
                                                parameters.get(&(callee_key.clone(), i))
                                            else {
                                                continue;
                                            };
                                            let dest = (callee_key.clone(), param.clone());
                                            let atext = node_text(src, arg).trim();
                                            if arg.ty() != b"identifier" {
                                                facts.hidden.insert(dest);
                                            } else {
                                                let from = (fkey.clone(), atext.to_owned());
                                                if param_sources
                                                    .insert(dest.clone(), from.clone())
                                                    .is_some_and(|prev| prev != from)
                                                {
                                                    facts.hidden.insert(dest.clone());
                                                }
                                                forwarded.entry(from).or_default().push(dest);
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        if matches!(
                            n.ty(),
                            b"short_var_declaration"
                                | b"var_spec"
                                | b"const_spec"
                                | b"range_clause"
                                | b"receive_statement"
                                | b"type_switch_statement"
                        ) {
                            stack.push(FactStep::AfterDecl(n));
                        }
                        for child in n.children().into_iter().rev() {
                            stack.push(FactStep::Enter(child));
                        }
                    }
                }
            }
        }
    }

    // 5. Finalize unwritten package string vars into `pkg_consts` (only if not shadowed by const).
    let var_dupes: HashSet<String> = var_str_seen
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| k)
        .collect();
    for _ in 0..16 {
        let mut changed = false;
        for (name, rhs) in &var_str_raw {
            if facts.pkg_const_names.contains(name)
                || var_dupes.contains(name)
                || var_written.contains(name)
                || facts.pkg_consts.contains_key(name)
            {
                continue;
            }
            if let Some(val) = eval_go_string_text(rhs, &|id| facts.pkg_consts.get(id).cloned(), 0)
            {
                facts.pkg_consts.insert(name.clone(), val);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // 6. Finalize struct field routers (preserving Go's collision/exclusion rule).
    for (struct_ty, fname, fw) in field_candidates {
        match fw {
            None => {
                facts.excluded_fields.insert(fname);
            }
            Some(framework) => {
                if let Some(st) = struct_ty {
                    facts.typed_fields.insert((st, fname.clone()), framework);
                }
                if let Some(&prev) = facts.router_fields.get(&fname) {
                    if prev != framework {
                        facts.excluded_fields.insert(fname);
                    }
                } else {
                    facts.router_fields.insert(fname, framework);
                }
            }
        }
    }
    for bad in &facts.excluded_fields {
        facts.router_fields.remove(bad);
    }

    // 7. Resolve package-level router vars (fixed point for `var api = r.Group(apiV1)`).
    let router_dupes: HashSet<String> = pkg_router_seen
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| k)
        .collect();
    for name in &router_dupes {
        facts.pkg_routers.insert(name.clone(), None);
    }
    let mut pkg_router_parents: Vec<(String, String)> = Vec::new();
    for (name, rhs) in &pkg_router_raw {
        if router_dupes.contains(name)
            || var_written.contains(name)
            || facts.hidden_pkg_routers.contains(name)
        {
            facts.pkg_routers.insert(name.clone(), None);
            continue;
        }
        if let Some(fw) = exact_constructor_framework(rhs) {
            facts.pkg_routers.insert(
                name.clone(),
                Some(RouterState {
                    framework: fw.to_owned(),
                    prefix: Some(String::new()),
                    is_http: fw == "http",
                    unplaced: false,
                    factory: None,
                }),
            );
        }
    }
    for _ in 0..16 {
        let mut changed = false;
        for (name, rhs) in &pkg_router_raw {
            if router_dupes.contains(name)
                || var_written.contains(name)
                || facts.hidden_pkg_routers.contains(name)
                || facts.pkg_routers.contains_key(name)
            {
                continue;
            }
            if let Some((recv, arg)) = rhs.strip_suffix(')').and_then(|s| s.split_once(".Group(")) {
                let recv = recv.trim();
                if facts.hidden_pkg_routers.contains(recv) {
                    facts.hidden_pkg_routers.insert(name.clone());
                    facts.pkg_routers.insert(name.clone(), None);
                    changed = true;
                    continue;
                }
                let arg = arg.split(',').next().unwrap_or("").trim();
                if let Some(Some(parent)) = facts.pkg_routers.get(recv) {
                    if let (Some(pp), Some(gp)) = (
                        parent.prefix.as_deref(),
                        eval_go_string_text(arg, &|id| facts.pkg_consts.get(id).cloned(), 0),
                    ) {
                        if gp.starts_with('/') && pp.len() + gp.len() <= MAX_PATH_LEN {
                            let st = RouterState {
                                framework: parent.framework.clone(),
                                prefix: Some(crate::edges::routes::join(pp, &gp)),
                                is_http: parent.is_http,
                                unplaced: parent.unplaced,
                                factory: None,
                            };
                            facts.pkg_routers.insert(name.clone(), Some(st));
                            pkg_router_parents.push((name.clone(), recv.to_owned()));
                            changed = true;
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Propagate `hidden_pkg_routers` from parent router to derived package groups.
    for _ in 0..16 {
        let mut changed = false;
        for (child, parent) in &pkg_router_parents {
            if facts.hidden_pkg_routers.contains(parent)
                && facts.hidden_pkg_routers.insert(child.clone())
            {
                facts.pkg_routers.insert(child.clone(), None);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Ensure any unresolved package router var stays explicitly unknown.
    for (name, _) in &pkg_router_raw {
        facts.pkg_routers.entry(name.clone()).or_insert(None);
    }

    // 8. Propagate `served` and `hidden` across forwarded parameters.
    for ((fkey, _), param) in &parameters {
        let dest = (fkey.clone(), param.clone());
        if !param_sources.contains_key(&dest) {
            facts.served.insert(dest);
        }
    }
    for set in [&mut facts.served, &mut facts.hidden] {
        let mut todo: Vec<BindingKey> = set.iter().cloned().collect();
        while let Some(from) = todo.pop() {
            if let Some(next) = forwarded.get(&from) {
                for b in next {
                    if set.insert(b.clone()) {
                        todo.push(b.clone());
                    }
                }
            }
        }
    }

    // Pre-register every function/method returning a router as a candidate factory
    // so Pass 3 can recognize `sub := newSub()` even before `newSub`'s file is walked.
    for (key, file_idx) in fn_return_router {
        facts.factories.insert(
            key,
            FactorySummary {
                file_idx,
                routes: Vec::new(),
                child_mounts: Vec::new(),
                tainted: false,
            },
        );
    }

    facts
}

fn exact_constructor_framework(raw_rhs: &str) -> Option<&'static str> {
    let rhs = strip_outer_parens(raw_rhs.trim());
    let rhs = rhs.strip_prefix('&').map(str::trim).unwrap_or(rhs);
    if let Some((callee, rest)) = rhs.split_once('(') {
        if rest.trim_end().ends_with(')')
            && crate::edges::routes::delimiter(rest, ')') == Some(rest.len() - 1)
        {
            return match callee.trim() {
                "http.NewServeMux" => Some("http"),
                "chi.NewRouter" | "chi.NewMux" => Some("chi"),
                "gin.New" | "gin.Default" => Some("gin"),
                "echo.New" => Some("echo"),
                "fiber.New" => Some("fiber"),
                "mux.NewRouter" => Some("mux"),
                "httprouter.New" => Some("httprouter"),
                _ => None,
            };
        }
        return None;
    }
    if let Some((ty, rest)) = rhs.split_once('{') {
        if rest.trim_end().ends_with('}') && ty.trim() == "http.ServeMux" {
            return Some("http");
        }
    }
    None
}

fn mark_hidden_target_scoped(
    target: Node,
    src: &str,
    fkey: &FnKey,
    facts: &mut PackageFacts<'_>,
    fact_scopes: &[HashSet<&str>],
) {
    match target.ty() {
        b"identifier" => {
            let name = node_text(src, target);
            facts.hidden.insert((fkey.clone(), name.to_owned()));
            if !fact_is_shadowed(fact_scopes, name) {
                facts.hidden_pkg_routers.insert(name.to_owned());
            }
        }
        b"selector_expression" => {
            if let Some(field) = target.field(b"field") {
                facts
                    .excluded_fields
                    .insert(node_text(src, field).to_owned());
            }
        }
        _ => {
            hide_wrapped_target(target, src, fkey, &mut facts.hidden);
        }
    }
}

fn hide_wrapped_pkg_routers(
    target: Node,
    src: &str,
    pkg_router_names: &HashSet<String>,
    fact_scopes: &[HashSet<&str>],
    hidden_pkg_routers: &mut HashSet<String>,
) {
    let mut stack = vec![target];
    while let Some(n) = stack.pop() {
        if n.ty() == b"identifier" {
            let name = node_text(src, n);
            if !fact_is_shadowed(fact_scopes, name) && pkg_router_names.contains(name) {
                hidden_pkg_routers.insert(name.to_owned());
            }
        }
        stack.extend(n.children());
    }
}

fn hide_wrapped_target(target: Node, src: &str, fkey: &FnKey, hidden: &mut HashSet<BindingKey>) {
    let mut stack = vec![(target, target.end())];
    let mut locals: Vec<(&str, usize)> = Vec::new();
    while let Some((n, mut end)) = stack.pop() {
        if matches!(n.ty(), b"func_literal" | b"block") {
            end = n.end();
        }
        if matches!(n.ty(), b"parameter_declaration" | b"short_var_declaration") {
            if let Some(binding) = n.field(b"name").or_else(|| n.field(b"left")) {
                locals.push((node_text(src, binding), end));
            }
        } else if n.ty() == b"identifier" {
            let key = node_text(src, n);
            if !locals
                .iter()
                .any(|&(local, until)| local == key && n.start() < until)
            {
                hidden.insert((fkey.clone(), key.to_owned()));
            }
        }
        stack.extend(n.children().into_iter().rev().map(|child| (child, end)));
    }
}

/// Detect local router variables returned from a function:
/// returns `(direct_names, wrapped_names)` where `wrapped_names` are returned
/// via a wrapper call like `return wrap(r)` and must be tainted/omitted.
fn returned_router_names<'a>(body: Node, src: &'a str) -> (HashSet<&'a str>, HashSet<&'a str>) {
    let mut direct = HashSet::new();
    let mut wrapped = HashSet::new();
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        // Don't descend into nested closures — their `return` returns from the closure.
        if n.ty() == b"func_literal" {
            continue;
        }
        if n.ty() == b"return_statement" {
            for child in n.children() {
                let items = if child.ty() == b"expression_list" {
                    expr_list_children(child)
                } else {
                    vec![child]
                };
                for item in items {
                    if item.ty() == b"identifier" {
                        direct.insert(node_text(src, item));
                    } else if item.ty() == b"call_expression" {
                        if let Some(args) = item.field(b"arguments") {
                            let mut astack = vec![args];
                            while let Some(a) = astack.pop() {
                                if a.ty() == b"identifier" {
                                    wrapped.insert(node_text(src, a));
                                } else {
                                    astack.extend(a.children());
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }
        stack.extend(n.children());
    }
    (direct, wrapped)
}

enum WalkStep {
    Enter(Node, usize),
    AfterDecl(Node),
    ExitScope,
}

fn resolve_chained_group<'a>(
    recv_text: &str,
    scopes: &ScopeStack<'a>,
    facts: &PackageFacts<'a>,
) -> Option<RouterState> {
    let (base, arg) = recv_text.strip_suffix(')')?.split_once(".Group(")?;
    let base = base.trim();
    let arg = arg.split(',').next().unwrap_or("").trim();
    let parent_state = resolve_receiver(base, scopes, facts)?;
    let parent_prefix = parent_state.prefix.as_deref()?;
    let gp = eval_go_string_text(arg, &|id| scopes.lookup_const(id, &facts.pkg_consts), 0)?;
    if !gp.starts_with('/') || parent_prefix.len() + gp.len() > MAX_PATH_LEN {
        return None;
    }
    Some(RouterState {
        framework: parent_state.framework,
        prefix: Some(crate::edges::routes::join(parent_prefix, &gp)),
        is_http: parent_state.is_http,
        unplaced: parent_state.unplaced,
        factory: None,
    })
}

fn resolve_receiver<'a>(
    recv_text: &str,
    scopes: &ScopeStack<'a>,
    facts: &PackageFacts<'a>,
) -> Option<RouterState> {
    let recv_text = recv_text.trim();
    if recv_text.is_empty() {
        return None;
    }
    if recv_text == "http" {
        return Some(RouterState {
            framework: "http".into(),
            prefix: Some(String::new()),
            is_http: true,
            unplaced: false,
            factory: None,
        });
    }
    if recv_text.contains(".Group(") {
        return resolve_chained_group(recv_text, scopes, facts);
    }
    if recv_text.contains('.') {
        // Struct-field router selector (`s.Mux`, `s.srv.router`).
        let root_ident = recv_text.split('.').next()?;
        let field_name = recv_text.rsplit('.').next()?;
        if !scopes.is_declared(root_ident, facts) {
            return None;
        }
        if facts.excluded_fields.contains(field_name) {
            return None;
        }
        let fw = if let Some(ty) = scopes.lookup_type(root_ident, facts) {
            facts
                .typed_fields
                .get(&(ty, field_name.to_owned()))
                .copied()
                .or_else(|| facts.router_fields.get(field_name).copied())?
        } else {
            facts.router_fields.get(field_name).copied()?
        };
        return Some(RouterState {
            framework: fw.to_owned(),
            prefix: Some(String::new()),
            is_http: fw == "http",
            unplaced: true,
            factory: None,
        });
    }
    match scopes.lookup_router(recv_text, facts) {
        LocalRouter::Known(state) if state.prefix.is_some() => Some(state),
        _ => None,
    }
}

/// Resolve all files of a single Go package.
pub(super) fn resolve_package(files: &[&File], reg: &mut Registered) -> PackageOutput {
    let mut output = PackageOutput {
        per_file: (0..files.len()).map(|_| FileOutput::default()).collect(),
    };
    if !package_has_route_hint(files) {
        return output;
    }

    let mut parser = Parser::new(unsafe { tree_sitter_go() });
    let mut total_bytes = 0usize;
    let mut trees = Vec::with_capacity(files.len());
    let mut utf8_srcs: Vec<Option<&str>> = Vec::with_capacity(files.len());
    for f in files {
        let Ok(src) = std::str::from_utf8(&f.content) else {
            trees.push(None);
            utf8_srcs.push(None);
            continue;
        };
        total_bytes += src.len();
        let Some(mut tree) = parser.parse(&f.content) else {
            trees.push(None);
            utf8_srcs.push(Some(src));
            continue;
        };
        if unsafe { ts_tree_root_node(tree.0) }.has_error() {
            if let Some(retry) = crate::syntax::go_gap::retry_new_expression(&f.content) {
                tree = retry;
            }
        }
        trees.push(Some(tree));
        utf8_srcs.push(Some(src));
    }

    let mut parsed: Vec<ParsedFile<'_>> = Vec::with_capacity(files.len());
    let mut parsed_to_file: Vec<usize> = Vec::with_capacity(files.len());
    for (idx, ((f, tree_opt), src_opt)) in files
        .iter()
        .zip(trees.iter())
        .zip(utf8_srcs.into_iter())
        .enumerate()
    {
        if let (Some(tree), Some(src)) = (tree_opt, src_opt) {
            let root = unsafe { ts_tree_root_node(tree.0) };
            let malformed = root.has_error();
            let imports = collect_imports(root, src);
            parsed.push(ParsedFile {
                file: f,
                src,
                root,
                malformed,
                imports,
            });
            parsed_to_file.push(idx);
        }
    }

    if parsed.is_empty() {
        return output;
    }

    let mut facts = build_package_facts(&parsed);
    let mut budget = (1usize << 21) + 64 * total_bytes;

    // Pass 3: Iterative, lexically-scoped walk of each file in the package.
    for (pidx, pf) in parsed.iter().enumerate() {
        let orig_idx = parsed_to_file[pidx];
        let src = pf.src;
        let f = pf.file;
        let out = &mut output.per_file[orig_idx];
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut candidates: Vec<(bool, usize, usize, Relation)> = Vec::new();
        let mut scopes = ScopeStack::new();
        let mut current_fn = FnKey::func("");
        let mut current_fn_sym_id = String::new();
        let mut returned_names: HashSet<&str> = HashSet::new();
        let mut wrapped_returned_names: HashSet<&str> = HashSet::new();
        let mut pending_closures: HashMap<usize, RouterState> = HashMap::new();
        let mut in_factory = false;
        let mut stack = vec![WalkStep::Enter(pf.root, 0usize)];

        while let Some(step) = stack.pop() {
            match step {
                WalkStep::ExitScope => {
                    scopes.pop();
                }
                WalkStep::AfterDecl(decl) => match decl.ty() {
                    b"short_var_declaration" | b"assignment_statement" => {
                        let is_short = decl.ty() == b"short_var_declaration";
                        if let (Some(left), Some(right)) =
                            (decl.field(b"left"), decl.field(b"right"))
                        {
                            let lhs_nodes = expr_list_children(left);
                            let rhs_nodes = expr_list_children(right);
                            for (i, lhs) in lhs_nodes.into_iter().enumerate() {
                                if lhs.ty() != b"identifier" {
                                    continue;
                                }
                                let name = node_text(src, lhs);
                                if !is_short && scopes.invalidate_outer(name) {
                                    continue;
                                }
                                bind_local_rhs(
                                    name,
                                    rhs_nodes.get(i).copied(),
                                    None,
                                    decl.end(),
                                    pf.root,
                                    src,
                                    pidx,
                                    &current_fn,
                                    in_factory,
                                    &returned_names,
                                    &wrapped_returned_names,
                                    &mut scopes,
                                    &mut facts,
                                );
                            }
                        }
                    }
                    b"var_spec" => {
                        let (names, values) = spec_names_and_values(decl, src);
                        let declared_ty = decl.field(b"type").map(|t| node_text(src, t).trim());
                        for (i, name) in names.into_iter().enumerate() {
                            bind_local_rhs(
                                name,
                                values.get(i).copied(),
                                declared_ty,
                                decl.end(),
                                pf.root,
                                src,
                                pidx,
                                &current_fn,
                                in_factory,
                                &returned_names,
                                &wrapped_returned_names,
                                &mut scopes,
                                &mut facts,
                            );
                        }
                    }
                    b"const_spec" => {
                        let (names, values) = spec_names_and_values(decl, src);
                        for (i, name) in names.into_iter().enumerate() {
                            let val = values.get(i).and_then(|v| {
                                eval_go_string_node(
                                    *v,
                                    src,
                                    &|id| scopes.lookup_const(id, &facts.pkg_consts),
                                    0,
                                )
                            });
                            let cur = scopes.cur();
                            cur.locals.insert(name);
                            cur.consts.insert(name, val);
                        }
                    }
                    b"range_clause" | b"receive_statement" => {
                        let op = src
                            .get(
                                decl.field(b"left").map_or(decl.start(), |l| l.end())
                                    ..decl.field(b"right").map_or(decl.end(), |r| r.start()),
                            )
                            .unwrap_or("");
                        if let Some(left) = decl.field(b"left") {
                            for lhs in expr_list_children(left) {
                                if lhs.ty() == b"identifier" {
                                    let name = node_text(src, lhs);
                                    if op.contains(":=") {
                                        let cur = scopes.cur();
                                        cur.locals.insert(name);
                                        cur.param_or_var_names.insert(name);
                                        cur.consts.remove(name);
                                    } else if !scopes.invalidate_outer(name) {
                                        let cur = scopes.cur();
                                        cur.locals.insert(name);
                                        cur.param_or_var_names.insert(name);
                                        cur.consts.remove(name);
                                        cur.routers.insert(name, LocalRouter::Unknown);
                                    }
                                }
                            }
                        }
                    }
                    b"type_switch_statement" => {
                        if let Some(alias) = decl.field(b"alias") {
                            for lhs in expr_list_children(alias) {
                                if lhs.ty() == b"identifier" {
                                    let name = node_text(src, lhs);
                                    let cur = scopes.cur();
                                    cur.locals.insert(name);
                                    cur.param_or_var_names.insert(name);
                                }
                            }
                        }
                    }
                    _ => {}
                },
                WalkStep::Enter(n, depth) => {
                    if !charge_budget(
                        &mut budget,
                        if n.ty() == b"call_expression" {
                            2 * depth + 1
                        } else {
                            1
                        },
                        &f.path,
                        src.len(),
                        reg,
                    ) {
                        out.named.clear();
                        out.inline.clear();
                        out.calls.clear();
                        candidates.clear();
                        out.failed = true;
                        break;
                    }
                    if n.ty() == b"comment" {
                        spans.push((n.start(), n.end()));
                        continue;
                    }

                    // Skip top-level `const_declaration` and `var_declaration` body bindings
                    // from entering the file scope as local shadows (they're already in `pkg`).
                    let at_top_level = scopes.scopes.len() == 1;
                    if at_top_level
                        && matches!(
                            n.ty(),
                            b"const_declaration"
                                | b"var_declaration"
                                | b"type_declaration"
                                | b"import_declaration"
                        )
                    {
                        continue;
                    }

                    let enters_scope = matches!(
                        n.ty(),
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
                    );
                    let next_depth = if enters_scope { depth + 1 } else { depth };
                    if enters_scope {
                        scopes.push();
                        stack.push(WalkStep::ExitScope);
                    }

                    // Enter function/method header.
                    if matches!(n.ty(), b"function_declaration" | b"method_declaration") {
                        if let Some((recv_ty, fname)) = fn_key(n, src) {
                            current_fn = if recv_ty.is_empty() {
                                FnKey::func(fname)
                            } else {
                                FnKey::method(recv_ty, fname)
                            };
                            current_fn_sym_id = facts
                                .fn_symbols
                                .get(&current_fn)
                                .map(|s| s.id.clone())
                                .unwrap_or_default();
                            in_factory = facts.factories.contains_key(&current_fn);
                            let (direct, wrapped) = n
                                .field(b"body")
                                .map(|b| returned_router_names(b, src))
                                .unwrap_or_default();
                            returned_names = direct;
                            wrapped_returned_names = wrapped;
                            if n.ty() == b"method_declaration" {
                                if let (Some(rname), Some(rty)) = method_receiver_info(n, src) {
                                    let cur = scopes.cur();
                                    cur.locals.insert(rname);
                                    cur.var_types.insert(rname, rty.to_owned());
                                    scopes.method_receiver = Some((rname, rty));
                                }
                            } else {
                                scopes.method_receiver = None;
                            }
                        }
                    } else if n.ty() == b"func_literal" {
                        if let Some(bound) = pending_closures.remove(&n.start()) {
                            if let Some(param) = n.field(b"parameters").and_then(|p| {
                                p.children()
                                    .into_iter()
                                    .find(|c| c.ty() == b"parameter_declaration")
                            }) {
                                if let Some(pname) =
                                    param_names_and_type(param, src).0.first().copied()
                                {
                                    scopes.cur().locals.insert(pname);
                                    scopes
                                        .cur()
                                        .routers
                                        .insert(pname, LocalRouter::Known(bound));
                                }
                            }
                        }
                    } else if n.ty() == b"parameter_declaration" {
                        let (names, ty_opt) = param_names_and_type(n, src);
                        if let Some(raw_ty) = ty_opt {
                            for pname in names {
                                if scopes.cur().routers.contains_key(pname) {
                                    continue;
                                }
                                let cur = scopes.cur();
                                cur.locals.insert(pname);
                                cur.param_or_var_names.insert(pname);
                                cur.consts.remove(pname);
                                if is_known_non_router_type(raw_ty) {
                                    cur.clients.insert(pname);
                                    cur.routers.insert(pname, LocalRouter::NotRouter);
                                } else if is_known_group_type(raw_ty) {
                                    cur.routers.insert(pname, LocalRouter::Unknown);
                                } else if let Some(fw) = root_framework_for_type(raw_ty) {
                                    let bkey = (current_fn.clone(), pname.to_owned());
                                    if facts.hidden.contains(&bkey) {
                                        cur.routers.insert(pname, LocalRouter::Unknown);
                                    } else {
                                        let unplaced = matches!(fw, "chi" | "fiber")
                                            || (fw == "http" && !facts.served.contains(&bkey));
                                        cur.routers.insert(
                                            pname,
                                            LocalRouter::Known(RouterState {
                                                framework: fw.to_owned(),
                                                prefix: Some(String::new()),
                                                is_http: fw == "http",
                                                unplaced,
                                                factory: None,
                                            }),
                                        );
                                    }
                                } else if let Some(base) = type_base_name(raw_ty) {
                                    cur.var_types.insert(pname, base.to_owned());
                                    // Local interface/undeclared-type parameter heuristic
                                    // (e.g. `func register(r Router)`), excluding declared
                                    // local structs (e.g. `func shadow(r *customClient)`) and
                                    // non-router interfaces (e.g. `type MyClient interface`).
                                    if !facts.local_structs.contains(base)
                                        && !facts.non_router_interfaces.contains(base)
                                    {
                                        cur.routers.insert(
                                            pname,
                                            LocalRouter::Known(RouterState {
                                                framework: String::new(),
                                                prefix: Some(String::new()),
                                                is_http: false,
                                                unplaced: false,
                                                factory: None,
                                            }),
                                        );
                                    } else {
                                        cur.routers.insert(pname, LocalRouter::Unknown);
                                    }
                                } else if raw_ty.contains('.') || raw_ty.contains("Group") {
                                    cur.routers.insert(pname, LocalRouter::Unknown);
                                }
                            }
                        }
                    }

                    // For declarations, evaluate children first then bind LHS in AfterDecl.
                    if matches!(
                        n.ty(),
                        b"short_var_declaration"
                            | b"assignment_statement"
                            | b"var_spec"
                            | b"const_spec"
                            | b"range_clause"
                            | b"receive_statement"
                            | b"type_switch_statement"
                    ) {
                        stack.push(WalkStep::AfterDecl(n));
                    }

                    // Push children in reverse order for left-to-right DFS.
                    let children = n.children();
                    for child in children.into_iter().rev() {
                        stack.push(WalkStep::Enter(child, next_depth));
                    }

                    // Handle call expressions immediately (before visiting nested args, so
                    // `pending_closures` is populated before entering `func_literal`).
                    if n.ty() == b"call_expression" {
                        let (Some(fun), args) = (n.field(b"function"), call_args(n)) else {
                            continue;
                        };
                        let name = node_text(src, fun).trim();
                        let (recv, method) = call_target(fun, src);
                        let Some(&first) = args.first() else { continue };

                        // Handle Group / Route / Mount / PathPrefix / StripPrefix.
                        if matches!(
                            method,
                            "Group" | "Route" | "Mount" | "PathPrefix" | "StripPrefix"
                        ) {
                            if first.ty() != b"func_literal" {
                                spans.push((first.start(), first.end()));
                            }
                            if matches!(method, "Route" | "Group") {
                                if let Some(closure) =
                                    args.last().filter(|a| a.ty() == b"func_literal")
                                {
                                    if let Some(parent) = resolve_receiver(recv, &scopes, &facts) {
                                        let prefix = if first.ty() == b"func_literal" {
                                            parent.prefix.clone()
                                        } else {
                                            match (
                                                parent.prefix.as_deref(),
                                                eval_go_string_node(
                                                    first,
                                                    src,
                                                    &|id| {
                                                        scopes.lookup_const(id, &facts.pkg_consts)
                                                    },
                                                    0,
                                                ),
                                            ) {
                                                (Some(pp), Some(gp))
                                                    if gp.starts_with('/')
                                                        && pp.len() + gp.len() <= MAX_PATH_LEN =>
                                                {
                                                    Some(crate::edges::routes::join(pp, &gp))
                                                }
                                                _ => None,
                                            }
                                        };
                                        if let Some(prefix) = prefix {
                                            pending_closures.insert(
                                                closure.start(),
                                                RouterState {
                                                    framework: parent.framework,
                                                    prefix: Some(prefix),
                                                    is_http: parent.is_http,
                                                    unplaced: parent.unplaced,
                                                    factory: parent.factory,
                                                },
                                            );
                                        }
                                    }
                                }
                            } else if method == "Mount" && args.len() == 2 {
                                // Record cross-file factory mount sites (and child mounts inside factories).
                                if let Some(mp) = eval_go_string_node(
                                    first,
                                    src,
                                    &|id| scopes.lookup_const(id, &facts.pkg_consts),
                                    0,
                                )
                                .filter(|p| p.starts_with('/'))
                                {
                                    let target = args[1];
                                    let maybe_factory: Option<(FnKey, usize)> = match target.ty() {
                                        b"call_expression" => target
                                            .field(b"function")
                                            .and_then(|c| {
                                                facts.resolve_factory_key(c, src, &scopes)
                                            })
                                            .map(|k| (k.clone(), facts.factories[&k].file_idx)),
                                        b"identifier" => {
                                            let vname = node_text(src, target);
                                            let bkey = (current_fn.clone(), vname.to_owned());
                                            if facts.hidden.contains(&bkey) {
                                                None
                                            } else {
                                                scopes.lookup_factory(vname)
                                            }
                                        }
                                        _ => None,
                                    };
                                    if let Some((factory_key, factory_pidx)) = maybe_factory {
                                        if in_factory {
                                            // Only attach child mounts made on the factory's own
                                            // returned router (never an unrelated local router).
                                            if resolve_receiver(recv, &scopes, &facts)
                                                .is_some_and(|st| st.factory.is_some())
                                            {
                                                if let Some(summary) =
                                                    facts.factories.get_mut(&current_fn)
                                                {
                                                    summary.child_mounts.push(FactoryChildMount {
                                                        mount_prefix: mp,
                                                        child_key: factory_key,
                                                    });
                                                }
                                            }
                                        } else if factory_pidx != pidx {
                                            // Only expand cross-file returned routers!
                                            // Same-file returned routers stay omitted (Trail 3692 (e) & (6)).
                                            if let Some(parent) =
                                                resolve_receiver(recv, &scopes, &facts)
                                            {
                                                if let Some(pp) = parent.prefix {
                                                    facts.factory_mounts.push(
                                                        PendingFactoryMount {
                                                            caller_file_idx: orig_idx,
                                                            mount_prefix: mp,
                                                            parent_prefix: pp,
                                                            parent_unplaced: parent.unplaced,
                                                            factory_key,
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            continue;
                        }

                        // Skip HTTP client calls and mask their string args.
                        if scopes.is_client(recv, &facts)
                            || recv == "fiber"
                            || recv == "http.DefaultClient"
                            || recv.is_empty() && name.ends_with("Request")
                            || matches!(
                                name,
                                "http.Get"
                                    | "http.Post"
                                    | "http.Head"
                                    | "http.PostForm"
                                    | "http.NewRequest"
                                    | "http.NewRequestWithContext"
                                    | "httptest.NewRequest"
                                    | "httptest.NewRequestWithContext"
                            )
                        {
                            for arg in &args {
                                if matches!(
                                    arg.ty(),
                                    b"interpreted_string_literal" | b"raw_string_literal"
                                ) {
                                    spans.push((arg.start(), arg.end()));
                                }
                            }
                            continue;
                        }

                        let (index, order) = match method {
                            "HandleFunc" => (0, 0),
                            "MethodFunc" => (1, 0),
                            "Handle" => (0, 1),
                            "Method" => (1, 1),
                            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
                            | "CONNECT" | "TRACE" | "Get" | "Post" | "Put" | "Patch" | "Delete"
                            | "Head" | "Options" | "Connect" | "Trace" | "Any" | "All" => (0, 2),
                            _ => continue,
                        };
                        if args.len() < index + 2 {
                            continue;
                        }
                        let arg = args[index];
                        spans.push((arg.start(), arg.end()));
                        if method == "Handle" && !node_text(src, first).starts_with("\"/") {
                            spans.push((args[1].start(), args[1].end()));
                        }

                        let Some(recv_state) = resolve_receiver(recv, &scopes, &facts) else {
                            continue;
                        };
                        let Some(prefix) = recv_state.prefix.as_deref() else {
                            continue;
                        };
                        let Some(raw_path) = eval_go_string_node(
                            arg,
                            src,
                            &|id| scopes.lookup_const(id, &facts.pkg_consts),
                            0,
                        ) else {
                            continue;
                        };
                        let http = recv_state.is_http;
                        let verb = if http {
                            raw_path
                                .split_once([' ', '\t'])
                                .filter(|(m, _)| {
                                    !m.is_empty() && m.bytes().all(|c| c.is_ascii_uppercase())
                                })
                                .map(|(m, _)| m)
                        } else {
                            None
                        };
                        let composed;
                        let path = if http {
                            let Some(p) = mux_path(&raw_path) else {
                                continue;
                            };
                            p
                        } else {
                            if !raw_path.starts_with('/') {
                                continue;
                            }
                            if prefix.len() + raw_path.len() > MAX_PATH_LEN {
                                continue;
                            }
                            composed = crate::edges::routes::join(prefix, &raw_path);
                            &composed
                        };
                        if !path.starts_with('/') || http && order == 2 || pf.malformed && !http {
                            continue;
                        }

                        let mut h = if index == 0 && args.len() == 2 {
                            node_text(src, args[1]).trim()
                        } else {
                            ""
                        };
                        if method == "Handle" {
                            h = h
                                .strip_prefix("http.HandlerFunc(")
                                .or_else(|| h.strip_prefix("HandlerFunc("))
                                .and_then(|h| h.strip_suffix(')'))
                                .unwrap_or("")
                                .trim();
                        }
                        let is_name = re!(r"^[A-Za-z_][\w]*(?:\.[A-Za-z_][\w]*)?$").is_match(h);
                        let line = unsafe { ts_node_start_point(n).row } as usize + 1;
                        let chained = recv.contains(".Group(");
                        let ev_kind = match order {
                            0 => "go_http_handle_func",
                            1 => "go_http_handler_func",
                            _ if chained => "go_router_group_method",
                            _ => "go_router_method",
                        };

                        // If inside a returned-router factory and registering on its returned
                        // router, resolve the handler now (while lexical scopes and method
                        // receiver are live) and capture as a relative factory route.
                        if let Some((ref fkey, _)) = recv_state.factory {
                            if !pf.malformed {
                                let resolved_handler = facts.resolve_handler_idx(
                                    &parsed,
                                    pidx,
                                    &pf.imports,
                                    &scopes,
                                    h,
                                );
                                if let Some(summary) = facts.factories.get_mut(fkey) {
                                    summary.routes.push(FactoryRoute {
                                        rel_path: path.to_owned(),
                                        verb: verb.map(str::to_owned),
                                        handler_expr: h.to_owned(),
                                        resolved_handler,
                                        evidence_kind: ev_kind,
                                        reg_line: line,
                                        reg_fn_id: current_fn_sym_id.clone(),
                                        reg_file_idx: orig_idx,
                                    });
                                }
                            }
                            continue;
                        }

                        let unplaced = recv_state.unplaced;
                        let detail =
                            verb.map_or_else(|| path.to_string(), |v| format!("{v} {path}"));
                        if let Some(target_sym) =
                            facts.resolve_handler(pidx, &pf.imports, &scopes, h)
                        {
                            let mut r = edge(target_sym, path, NAMED, unplaced);
                            r.evidence[0] =
                                Evidence::symbol(ev_kind, target_sym, &format!("{detail} -> {h}"));
                            out.named.push(r);
                            if !current_fn_sym_id.is_empty() && current_fn_sym_id != target_sym.id {
                                out.calls.push(call_edge(
                                    &current_fn_sym_id,
                                    target_sym,
                                    &f.path,
                                    line,
                                    h,
                                ));
                            }
                            continue;
                        }
                        if pf.malformed {
                            continue;
                        }
                        if let Some(enclosing) = enclosing_symbol(f, line) {
                            let mut r = edge(enclosing, path, INLINE, unplaced);
                            r.evidence[0].detail = detail;
                            candidates.push((is_name, order, n.start(), r));
                        }
                    }
                }
            }
        }

        if pf.malformed {
            reg.failures.push(Diagnostic {
                code: "E_PARSE_ERROR".into(),
                severity: "warning".into(),
                file_path: f.path.clone(),
                effect_on_semantic_completeness: "Go route binding parse failed; only conservative named-handler token recovery retained and generic route-literal fallback omitted".into(),
                effect_scope: "file".into(),
                detail: "Go parser rejected the source, including package-clause recovery".into(),
                ..Default::default()
            });
            reg.masks.insert(f.path.clone(), vec![(0, src.len())]);
            out.failed = true;
        } else if !out.failed && !spans.is_empty() {
            reg.masks.insert(f.path.clone(), spans);
        }
        if !out.failed {
            candidates.sort_by_key(|x| (x.0, x.1, x.2));
            out.inline.extend(candidates.into_iter().map(|x| x.3));
        }
    }

    // Pass 4: Expand cross-file mounted returned-router factories (iterative worklist).
    let mounts = std::mem::take(&mut facts.factory_mounts);
    for mount in mounts {
        let mut work = vec![(mount.mount_prefix, mount.factory_key, 0usize)];
        let mut visited: HashSet<(String, FnKey)> = HashSet::new();
        while let Some((prefix, fkey, depth)) = work.pop() {
            if depth > MAX_MOUNT_DEPTH || !visited.insert((prefix.clone(), fkey.clone())) {
                continue;
            }
            let Some(summary) = facts.factories.get(&fkey) else {
                continue;
            };
            if summary.tainted {
                continue;
            }
            let fpidx = summary.file_idx;
            let f_pf = &parsed[fpidx];
            let f_file = f_pf.file;
            let routes_snapshot = summary.routes.clone();
            let children_snapshot = summary.child_mounts.clone();
            let composed_prefix = crate::edges::routes::join(&mount.parent_prefix, &prefix);

            for child in children_snapshot {
                let next_prefix = crate::edges::routes::join(&prefix, &child.mount_prefix);
                if next_prefix.len() <= MAX_PATH_LEN {
                    work.push((next_prefix, child.child_key, depth + 1));
                }
            }

            for fr in routes_snapshot {
                if composed_prefix.len() + fr.rel_path.len() > MAX_PATH_LEN {
                    continue;
                }
                let full_path = crate::edges::routes::join(&composed_prefix, &fr.rel_path);
                let detail = fr
                    .verb
                    .as_deref()
                    .map_or_else(|| full_path.clone(), |v| format!("{v} {full_path}"));
                if let Some((hpidx, hsidx)) = fr.resolved_handler {
                    let target_sym = &parsed[hpidx].file.symbols[hsidx];
                    let mut r = edge(target_sym, &full_path, NAMED, mount.parent_unplaced);
                    r.evidence[0] = Evidence::symbol(
                        fr.evidence_kind,
                        target_sym,
                        &format!("{detail} -> {}", fr.handler_expr),
                    );
                    output.per_file[mount.caller_file_idx].named.push(r);
                    if !fr.reg_fn_id.is_empty() && fr.reg_fn_id != target_sym.id {
                        output.per_file[fr.reg_file_idx].calls.push(call_edge(
                            &fr.reg_fn_id,
                            target_sym,
                            &f_file.path,
                            fr.reg_line,
                            &fr.handler_expr,
                        ));
                    }
                } else if let Some(enclosing) = enclosing_symbol(f_file, fr.reg_line) {
                    let mut r = edge(enclosing, &full_path, INLINE, mount.parent_unplaced);
                    r.evidence[0].detail = detail;
                    output.per_file[mount.caller_file_idx].inline.push(r);
                }
            }
        }
    }

    output
}

/// Bind a local variable or `var_spec` RHS inside Pass 3 (single source of truth
/// for `:=`, `=`, and local `var`).
#[allow(clippy::too_many_arguments)]
fn bind_local_rhs<'a>(
    name: &'a str,
    rhs_node: Option<Node>,
    declared_ty: Option<&'a str>,
    decl_end: usize,
    file_root: Node,
    src: &'a str,
    pidx: usize,
    current_fn: &FnKey,
    in_factory: bool,
    returned_names: &HashSet<&'a str>,
    wrapped_returned_names: &HashSet<&'a str>,
    scopes: &mut ScopeStack<'a>,
    facts: &mut PackageFacts<'a>,
) {
    let cur = scopes.cur();
    cur.locals.insert(name);
    cur.param_or_var_names.insert(name);
    cur.consts.remove(name);
    cur.routers.remove(name);
    cur.clients.remove(name);
    cur.factory_locals.remove(name);
    if let Some(t) = declared_ty {
        if t.trim_start_matches('*').trim() == "http.Client" {
            cur.clients.insert(name);
            return;
        } else if let Some(base) = type_base_name(t) {
            cur.var_types.insert(name, base.to_owned());
        }
    }
    let Some(rhs_node) = rhs_node else {
        if declared_ty.is_some() {
            return;
        }
        scopes.cur().routers.insert(name, LocalRouter::Unknown);
        return;
    };
    let rhs = node_text(src, rhs_node).trim();
    if let Some(fw) = constructor_framework_node(rhs_node, src) {
        let bkey = (current_fn.clone(), name.to_owned());
        let is_wrapped = wrapped_returned_names.contains(name);
        let is_returned = returned_names.contains(name);
        if is_wrapped || (is_returned && facts.hidden.contains(&bkey)) {
            if in_factory {
                if let Some(summary) = facts.factories.get_mut(current_fn) {
                    summary.tainted = true;
                }
            }
            scopes.cur().routers.insert(name, LocalRouter::Unknown);
            return;
        }
        let prefix = if is_returned && is_mountable_framework(fw) {
            None
        } else {
            facts.mounted_path(bkey.clone())
        };
        let unplaced = if fw == "http" {
            !facts.served.contains(&bkey)
                && !is_returned
                && decl_mux_escapes(file_root, src, current_fn, name, decl_end)
        } else {
            false
        };
        scopes.cur().routers.insert(
            name,
            if prefix.is_some() {
                LocalRouter::Known(RouterState {
                    framework: fw.to_owned(),
                    prefix: if is_returned && !in_factory {
                        None
                    } else {
                        prefix
                    },
                    is_http: fw == "http",
                    unplaced,
                    factory: None,
                })
            } else if is_returned && in_factory {
                // Inside an untainted factory, keep a relative prefix so routes can
                // be captured for cross-file callers.
                LocalRouter::Known(RouterState {
                    framework: fw.to_owned(),
                    prefix: Some(String::new()),
                    is_http: fw == "http",
                    unplaced: false,
                    factory: Some((current_fn.clone(), pidx)),
                })
            } else {
                LocalRouter::Unknown
            },
        );
    } else if let Some((recv_node, arg_node)) = is_group_call_node(rhs_node, src) {
        let recv = node_text(src, recv_node);
        let parent = resolve_receiver(recv, scopes, facts);
        let gp = eval_go_string_node(
            arg_node,
            src,
            &|id| scopes.lookup_const(id, &facts.pkg_consts),
            0,
        );
        let state = match (parent, gp) {
            (Some(p), Some(g))
                if g.starts_with('/')
                    && p.prefix
                        .as_deref()
                        .is_some_and(|pp| pp.len() + g.len() <= MAX_PATH_LEN) =>
            {
                let pp = p.prefix.as_deref().unwrap_or("");
                LocalRouter::Known(RouterState {
                    framework: p.framework,
                    prefix: Some(crate::edges::routes::join(pp, &g)),
                    is_http: p.is_http,
                    unplaced: p.unplaced,
                    factory: p.factory,
                })
            }
            _ => LocalRouter::Unknown,
        };
        scopes.cur().routers.insert(name, state);
    } else if rhs.contains(".Subrouter(") && rhs.contains(".PathPrefix(") {
        scopes.cur().routers.insert(name, LocalRouter::Unknown);
    } else if rhs_node.ty() == b"call_expression" {
        if let Some(callee) = rhs_node.field(b"function") {
            if let Some(fkey) = facts.resolve_factory_key(callee, src, scopes) {
                let fidx = facts.factories[&fkey].file_idx;
                scopes.cur().factory_locals.insert(name, (fkey, fidx));
            }
            let cname = node_text(src, callee).trim();
            if let Some(ty) = facts.fn_return_types.get(&FnKey::func(cname)) {
                scopes.cur().var_types.insert(name, ty.clone());
            }
        }
        scopes.cur().routers.insert(name, LocalRouter::Unknown);
    } else if rhs_node.ty() == b"unary_expression" || rhs_node.ty() == b"composite_literal" {
        let lit = if rhs_node.ty() == b"unary_expression" {
            rhs_node.field(b"operand")
        } else {
            Some(rhs_node)
        };
        if let Some(lit) = lit.filter(|l| l.ty() == b"composite_literal") {
            if let Some(ty) = lit.field(b"type") {
                let tname = node_text(src, ty).trim();
                if tname == "http.Client" {
                    scopes.cur().clients.insert(name);
                } else if let Some(base) = type_base_name(tname) {
                    scopes.cur().var_types.insert(name, base.to_owned());
                }
            }
        }
        scopes.cur().routers.insert(name, LocalRouter::NotRouter);
    } else if rhs_node.ty() == b"selector_expression" {
        if let Some(state) = resolve_receiver(rhs, scopes, facts) {
            scopes.cur().routers.insert(name, LocalRouter::Known(state));
        } else {
            scopes.cur().routers.insert(name, LocalRouter::Unknown);
        }
    } else {
        scopes.cur().routers.insert(name, LocalRouter::Unknown);
    }
}

/// Check if a local `http.ServeMux` escapes its declaration scope (outside selector calls).
fn decl_mux_escapes(root: Node, src: &str, fkey: &FnKey, name: &str, decl_end: usize) -> bool {
    for decl in root.children() {
        if !matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
            continue;
        }
        let Some((rty, fname)) = fn_key(decl, src) else {
            continue;
        };
        let cur_key = if rty.is_empty() {
            FnKey::func(fname)
        } else {
            FnKey::method(rty, fname)
        };
        if &cur_key != fkey {
            continue;
        }
        let mut stack = vec![decl];
        while let Some(node) = stack.pop() {
            if node.end() <= decl_end {
                continue;
            }
            if node.ty() == b"identifier" && node_text(src, node) == name {
                return true;
            }
            if node.ty() == b"selector_expression"
                && node
                    .field(b"operand")
                    .is_some_and(|op| node_text(src, op) == name)
            {
                continue;
            }
            stack.extend(node.children());
        }
    }
    false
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
        assert!(reg.rederived.len() == 4);

        // Mark all files cached and resolve again: zero packages re-derived.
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

        // Edit one file in pkg_a: ONLY pkg_a re-derives, pkg_b stays cached.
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
    fn package_name_parser_skips_comments_and_unicode() {
        assert_eq!(
            parse_package_name("// hi\n/* block */\npackage café"),
            Some("café")
        );
        assert_eq!(parse_package_name("package _"), None);
        assert_eq!(parse_package_name("package"), None);
    }
}
