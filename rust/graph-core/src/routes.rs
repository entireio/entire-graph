// Route registrations precede the per-symbol literal scan. The scan must
// ignore registration arguments even when no local handler can be named.
use super::{tree_sitter_go, ts_node_start_point, ts_tree_root_node, Node, Parser};
use crate::{
    edges::routes::{constants, expression},
    model::*,
};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};
macro_rules! re {
    ($p:literal) => {{
        static RE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(&crate::unicode::pattern($p)).unwrap());
        &*RE
    }};
}
#[path = "routes/go.rs"]
mod go_placement;

#[derive(Default)]
pub(crate) struct Registered {
    pub masks: HashMap<String, Vec<(usize, usize)>>,
    pub handled: HashSet<String>,
    pub failures: Vec<Diagnostic>,
}
const NAMED: &str = "Go net/http route registration resolved to local handler";
const INLINE:&str="Go route registration with an inline handler; route composed from its router, attributed to the enclosing symbol";
const TORNADO: &str = "Python Tornado route tuple resolved to local handler";
fn edge(s: &Symbol, path: &str, reason: &str, unplaced: bool) -> Relation {
    let confidence = match (reason, unplaced) {
        (TORNADO, _) => 0.78,
        (NAMED, false) => 0.86,
        (NAMED, true) => 0.66,
        (_, false) => 0.7,
        (_, true) => 0.5,
    };
    let resolution = if unplaced || reason == INLINE {
        "pattern"
    } else {
        "exact"
    };
    let mut r = Relation {
        from_id: s.id.clone(),
        to_id: format!("external:route:{path}"),
        kind: "HANDLES_ROUTE".into(),
        evidence: vec![if reason == TORNADO {
            Evidence::symbol("python_tornado_route", s, &format!("{path} -> {}", s.name))
        } else {
            Evidence::symbol("go_router_inline", s, path)
        }],
        confidence,
        reason: reason.into(),
        relation_scope: "external".into(),
        resolution: resolution.into(),
        target_kind: "route".into(),
        ..Default::default()
    };
    if unplaced {
        r.reason.push_str("; the router's mount prefix is not visible, so the route is relative to it and may be incomplete");
        r.warning_codes.push("ROUTE_PREFIX_UNRESOLVED".into());
    }
    r
}
fn tornado(f: &File, out: &mut Vec<Relation>) {
    let src = String::from_utf8_lossy(&f.content);
    for c in re!(r#"\(\s*[rRuUbB]*["']([^"']+)["']\s*,\s*([A-Za-z_][A-Za-z0-9_]*)\b"#)
        .captures_iter(&src)
    {
        let Some(s) = f.symbols.iter().find(|s| s.name == c[2]) else {
            continue;
        };
        let p = c[1]
            .trim_start_matches('^')
            .trim_end_matches('$')
            .trim_matches('/');
        let p = re!(r"\(\?P<([A-Za-z_][A-Za-z0-9_]*)>[^)]*\)").replace_all(p, "{$1}");
        let p = re!(r"\([^)]*\)")
            .replace_all(&p, "{param}")
            .replace("\\/", "/")
            .replace("\\d+", "{param}");
        out.push(edge(
            s,
            &crate::edges::routes::normalize(&format!("/{p}")),
            TORNADO,
            false,
        ));
    }
}
fn handler<'a>(f: &'a File, h: &str) -> Option<&'a Symbol> {
    let mut symbols = f
        .symbols
        .iter()
        .filter(|s| !matches!(s.kind.as_str(), "type" | "interface" | "struct" | "class"));
    if let Some(s) = symbols
        .clone()
        .find(|s| s.name == h || s.qualified_name == h)
    {
        return Some(s);
    }
    let (_, member) = h.split_once('.')?;
    let mut found = symbols.by_ref().filter(|s| s.name == member);
    found.next().filter(|_| found.next().is_none())
}
// ServeMux patterns may have a method and host before the path. Explicit
// wildcards must occupy a whole segment, and catch-alls must be last.
fn mux_path(pattern: &str) -> Option<&str> {
    if pattern.starts_with('/') {
        return Some(pattern);
    }
    let rest = if let Some((method, rest)) = pattern.split_once([' ', '\t']) {
        if method.is_empty() || !method.bytes().all(|c| c.is_ascii_uppercase()) {
            return None;
        }
        rest.trim_start_matches([' ', '\t'])
    } else {
        pattern
    };
    let (host, path) = rest.split_at(rest.find('/')?);
    if host.contains([' ', '\t', '{', '}']) || path.contains([' ', '\t']) || path.starts_with("//")
    {
        return None;
    }
    let mut segments = path.split('/').peekable();
    while let Some(segment) = segments.next() {
        if segment.contains(['{', '}'])
            && (!re!(r"^\{(?:[A-Za-z_][A-Za-z0-9_]*(?:\.\.\.)?|\$)\}$").is_match(segment)
                || (segments.peek().is_some() && (segment == "{$}" || segment.ends_with("...}"))))
        {
            return None;
        }
    }
    Some(path)
}

// Store bindings in declaration order. Each expires at the lexical scope's
// closing byte, including loop initializers, cases, and callback parameters.
#[derive(Default)]
struct Routers<'a> {
    bindings: Vec<(&'a str, usize, Option<String>)>,
}

impl<'a> Routers<'a> {
    fn expire(&mut self, offset: usize) {
        while self
            .bindings
            .last()
            .is_some_and(|(_, end, _)| *end <= offset)
        {
            self.bindings.pop();
        }
    }

    fn prefix(&self, receiver: &str) -> Option<&str> {
        self.bindings
            .iter()
            .rev()
            .find(|(name, _, _)| *name == receiver)
            .map_or(Some(""), |(_, _, path)| path.as_deref())
    }

    fn group(
        &self,
        receiver: &str,
        arg: &str,
        values: &crate::edges::routes::Values,
    ) -> Option<String> {
        let parent = self.prefix(receiver)?;
        let prefix = expression(arg, values)?;
        if !prefix.starts_with('/') || parent.len() + prefix.len() > 2048 {
            return None;
        }
        Some(crate::edges::routes::join(parent, &prefix))
    }
}

// Lexical uses matter for placement. A name inside a route string or a
// comment cannot escape the mux. Ignore its selector uses (mux.Handle, etc.).
fn mux_escapes(scope: Node, src: &str, name: &str, declaration_end: usize) -> bool {
    let mut stack = vec![scope];
    while let Some(node) = stack.pop() {
        if node.end() <= declaration_end {
            continue;
        }
        if node.ty() == b"identifier" && &src[node.start()..node.end()] == name {
            return true;
        }
        if node.ty() == b"selector_expression"
            && node
                .field(b"operand")
                .is_some_and(|operand| &src[operand.start()..operand.end()] == name)
        {
            continue;
        }
        stack.extend(node.children());
    }
    false
}

fn go(f: &File, reg: &mut Registered, named: &mut Vec<Relation>, inline: &mut Vec<Relation>) {
    let Ok(src) = std::str::from_utf8(&f.content) else {
        return;
    };
    if !re!(r"\b(?:HandleFunc|Handle|MethodFunc|Method|GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|CONNECT|TRACE|Get|Post|Put|Patch|Delete|Head|Options|Connect|Trace|Any|All|Group|Route|Mount|PathPrefix|StripPrefix)\s*\(").is_match(src){return}
    let mut parser = Parser::new(unsafe { tree_sitter_go() });
    let Some(mut tree) = parser.parse(&f.content) else {
        return;
    };
    // A grammar gap in new(expr) must not mask unrelated calls as malformed.
    // Keep the original tree for conservative recovery on real parse errors.
    if unsafe { ts_tree_root_node(tree.0) }.has_error() {
        if let Some(retry) = super::go_gap::retry_new_expression(&f.content) {
            tree = retry;
        }
    }
    let mut pending = vec![(unsafe { ts_tree_root_node(tree.0) }, src.len(), 0usize)];
    let mut routers = Routers::default();
    let mut budget = (1usize << 21) + 64 * src.len();
    let named_start = named.len();
    let mut spans = Vec::new();
    let mut candidates = Vec::new();
    let text = |n: Node| &src[n.start()..n.end()];
    let mut values = None;
    let mut roots = HashSet::new();
    let mut placed_roots = HashSet::new();
    let mut unknown = HashSet::new();
    let mut scope = src;
    let mut scope_node = pending[0].0;
    let mut function_name = "";
    let malformed = scope_node.has_error();
    let placements = go_placement::Placements::collect(scope_node, src, &mut values);
    let mut fields = HashSet::new();
    let mut not_routers = HashSet::new();
    let mut clients = HashSet::new();
    for c in re!(r"\bvar\s+([A-Za-z_]\w*)\s*(?:=\s*&?|\*)?http\.Client\b").captures_iter(src) {
        clients.extend(c.get(1).map(|m| m.as_str()));
    }
    while let Some((n, mut end, mut depth)) = pending.pop() {
        routers.expire(n.start());
        if matches!(
            n.ty(),
            b"block"
                | b"if_statement"
                | b"for_statement"
                | b"communication_case"
                | b"expression_case"
                | b"func_literal"
        ) {
            end = n.end();
            depth += 1;
        }
        // Charge lexical lookups for the receiver and handler. The native
        // syntax tree differs from Go's AST, so count both walks even when
        // the cached binding is immediately available.
        let steps = if n.ty() == b"call_expression" {
            2 * depth + 1
        } else {
            1
        };
        let Some(left) = budget.checked_sub(steps) else {
            named.truncate(named_start);
            reg.masks.insert(f.path.clone(), vec![(0, src.len())]);
            reg.failures.push(Diagnostic {
                code:"E_GO_ROUTE_BUDGET_EXCEEDED".into(), severity:"warning".into(), file_path:f.path.clone(),
                effect_on_semantic_completeness:"Go route analysis exceeded its work budget; HANDLES_ROUTE relations and literal fallback omitted for this file".into(),
                effect_scope:"file".into(), detail:"Scoped Go receiver and middleware resolution exhausted its bounded step budget".into(),
                ..Default::default()
            });
            return;
        };
        budget = left;
        if n.ty() == b"comment" {
            spans.push((n.start(), n.end()));
            continue;
        }
        pending.extend(
            n.children()
                .into_iter()
                .rev()
                .map(|child| (child, end, depth)),
        );
        match n.ty() {
            b"function_declaration" | b"method_declaration" => {
                roots.clear();
                placed_roots.clear();
                not_routers.clear();
                routers.bindings.clear();
                unknown.clear();
                scope = text(n);
                scope_node = n;
                function_name = n.field(b"name").map(text).unwrap_or("");
            }
            b"field_declaration" => {
                if let (Some(name), Some(t)) = (n.field(b"name"), n.field(b"type")) {
                    if text(t).ends_with("http.ServeMux") {
                        fields.insert(text(name));
                    }
                }
            }
            b"short_var_declaration" | b"assignment_statement" => {
                if let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) {
                    placed_roots.remove(text(left));
                    let rhs = text(right);
                    let name = text(left);
                    not_routers.remove(name);
                    if let Some((receiver, arg)) =
                        rhs.strip_suffix(')').and_then(|s| s.split_once(".Group("))
                    {
                        let prefix = routers.group(
                            receiver,
                            arg.split(',').next().unwrap_or(""),
                            values.get_or_insert_with(|| constants(src)),
                        );
                        routers.bindings.push((name, end, prefix));
                        unknown.remove(name);
                    } else if matches!(
                        rhs,
                        "chi.NewRouter()"
                            | "chi.NewMux()"
                            | "gin.New()"
                            | "gin.Default()"
                            | "echo.New()"
                            | "fiber.New()"
                    ) {
                        // A returned mountable router can be served under a prefix
                        // invisible in this file. Omit its bare paths.
                        let opaque = (rhs.starts_with("chi.") || rhs.starts_with("fiber."))
                            && scope.lines().any(|line| {
                                line.trim()
                                    .strip_prefix("return ")
                                    .is_some_and(|v| v.trim() == name)
                            });
                        routers.bindings.push((
                            name,
                            end,
                            if opaque {
                                None
                            } else {
                                placements.mounted_path((function_name, name))
                            },
                        ));
                        unknown.remove(name);
                    } else if rhs.starts_with("http.NewServeMux(")
                        || rhs.starts_with("&http.ServeMux{")
                    {
                        roots.insert(text(left));
                        unknown.remove(text(left));
                        // Local usage confined to selector calls cannot pass
                        // the mux to another owner that might prepend a path.
                        let key = (function_name, name);
                        if placements.served.contains(&key)
                            || !mux_escapes(scope_node, src, name, n.end())
                        {
                            placed_roots.insert(name);
                        }
                        if placements.hidden.contains(&key) {
                            unknown.insert(name);
                        }
                    } else if re!(r"^&?[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?\{").is_match(rhs) {
                        not_routers.insert(name);
                    } else if text(right).contains('(') {
                        unknown.insert(text(left));
                        roots.remove(text(left));
                    }
                }
            }
            b"parameter_declaration" => {
                if let (Some(name), Some(t)) = (n.field(b"name"), n.field(b"type")) {
                    if text(t).ends_with("http.ServeMux") {
                        let key = (function_name, text(name));
                        if placements.hidden.contains(&key)
                            || n.start()
                                >= scope_node
                                    .field(b"body")
                                    .map_or(scope_node.end(), |b| b.start())
                        {
                            unknown.insert(text(name));
                        } else {
                            roots.insert(text(name));
                            if placements.served.contains(&key) {
                                placed_roots.insert(text(name));
                            }
                        }
                    } else if matches!(text(t), "*gin.Context" | "*fiber.Ctx" | "*http.Client") {
                        not_routers.insert(text(name));
                    } else if (text(t).contains('.') || text(t).contains("Group"))
                        && !routers
                            .bindings
                            .iter()
                            .any(|(key, _, _)| *key == text(name))
                    {
                        unknown.insert(text(name));
                    }
                }
            }
            _ => {}
        }
        if n.ty() != b"call_expression" {
            continue;
        }
        let (Some(fun), Some(args)) = (n.field(b"function"), n.field(b"arguments")) else {
            continue;
        };
        let name = text(fun);
        let (recv, method) = name.rsplit_once('.').unwrap_or(("", name));
        let args: Vec<_> = args
            .children()
            .into_iter()
            .filter(|n| n.ty() != b"comment")
            .collect();
        let Some(&first) = args.first() else { continue };
        if matches!(
            method,
            "Group" | "Route" | "Mount" | "PathPrefix" | "StripPrefix"
        ) {
            if first.ty() != b"func_literal" {
                spans.push((first.start(), first.end()));
            }
            if matches!(method, "Route" | "Group") {
                if let Some(closure) = args.last().filter(|n| n.ty() == b"func_literal") {
                    if let Some(param) = closure
                        .field(b"parameters")
                        .and_then(|p| p.children().first().copied())
                        .and_then(|p| p.field(b"name"))
                    {
                        let prefix = if first.ty() == b"func_literal" {
                            routers.prefix(recv).map(str::to_owned)
                        } else {
                            routers.group(
                                recv,
                                text(first),
                                values.get_or_insert_with(|| constants(src)),
                            )
                        };
                        routers.bindings.push((text(param), closure.end(), prefix));
                    }
                }
            }
            continue;
        }
        if not_routers.contains(recv)
            || clients.contains(recv)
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
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" | "CONNECT"
            | "TRACE" | "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options"
            | "Connect" | "Trace" | "Any" | "All" => (0, 2),
            _ => continue,
        };
        if args.len() < index + 2 {
            continue;
        }
        let arg = args[index];
        spans.push((arg.start(), arg.end()));
        if method == "Handle" && !text(first).starts_with("\"/") {
            spans.push((args[1].start(), args[1].end()));
        }
        let chained = recv.strip_suffix(')').and_then(|s| s.split_once(".Group("));
        if recv.is_empty()
            || unknown.contains(recv)
            || chained.is_none()
                && recv.contains('.')
                && !fields.contains(recv.rsplit_once('.').map_or(recv, |p| p.1))
        {
            continue;
        }
        let raw = text(arg);
        let path =
            if raw.starts_with(['"', '\x60']) && raw.ends_with(['"', '\x60']) && !raw.contains('+')
            {
                raw[1..raw.len() - 1].to_owned()
            } else {
                let Some(p) = expression(raw, values.get_or_insert_with(|| constants(src))) else {
                    continue;
                };
                p
            };
        let http =
            recv == "http" || roots.contains(recv) || (recv.contains('.') && chained.is_none());
        let verb = if http {
            path.split_once([' ', '\t'])
                .filter(|(method, _)| method.bytes().all(|c| c.is_ascii_uppercase()))
                .map(|p| p.0)
        } else {
            None
        };
        let composed;
        let path = if http {
            let Some(path) = mux_path(&path) else {
                continue;
            };
            path
        } else {
            let prefix = match chained {
                Some((receiver, arg)) => {
                    routers.group(receiver, arg, values.get_or_insert_with(|| constants(src)))
                }
                None => routers.prefix(recv).map(str::to_owned),
            };
            let Some(prefix) = prefix else {
                continue;
            };
            if !path.starts_with('/') {
                continue;
            }
            composed = crate::edges::routes::join(&prefix, &path);
            &composed
        };
        if !path.starts_with('/') || http && order == 2 || malformed && !http {
            continue;
        }
        let mut h = if index == 0 && args.len() == 2 {
            text(args[1])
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
        let unplaced = http
            && recv != "http"
            && !placed_roots.contains(recv)
            && !scope.contains(&format!("{recv}.ServeHTTP("))
            && !scope.contains(&format!("NewServer({recv})"))
            && !scope.contains(&format!("NewTLSServer({recv})"))
            && !scope.contains(&format!("NewUnstartedServer({recv})"))
            && !scope.contains(&format!(", {recv})"))
            && !scope.contains(&format!("Handler: {recv}"));
        let detail = verb.map_or_else(|| path.to_string(), |v| format!("{v} {path}"));
        if let Some(s) = handler(f, h) {
            let kind = match order {
                0 => "go_http_handle_func",
                1 => "go_http_handler_func",
                _ if chained.is_some() => "go_router_group_method",
                _ => "go_router_method",
            };
            let mut r = edge(s, path, NAMED, unplaced);
            r.evidence[0] = Evidence::symbol(kind, s, &format!("{detail} -> {h}"));
            named.push(r);
            continue;
        }
        if malformed {
            continue;
        }
        let line = unsafe { ts_node_start_point(n).row } as usize + 1;
        if let Some(s) = f
            .symbols
            .iter()
            .filter(|s| {
                matches!(s.kind.as_str(), "function" | "method" | "variable")
                    && s.start_line <= line
                    && s.end_line >= line
            })
            .min_by_key(|s| s.end_line - s.start_line)
        {
            let mut r = edge(s, path, INLINE, unplaced);
            r.evidence[0].detail = detail;
            candidates.push((is_name, order, n.start(), r));
        }
    }
    if malformed {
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
    } else if !spans.is_empty() {
        reg.masks.insert(f.path.clone(), spans);
    }
    candidates.sort_by_key(|x| (x.0, x.1, x.2));
    inline.extend(candidates.into_iter().map(|x| x.3));
}
pub(crate) fn mounted(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    crate::edges::routes::js::mounted(inv, emit);
    crate::edges::routes::python::mounted(inv, emit);
}

// Keep the first emission position. A later registration with a known
// serving prefix upgrades an unplaced registration on the same handler.
fn prefer_placed(rows: Vec<Relation>) -> Vec<Relation> {
    let mut unique: Vec<Relation> = Vec::new();
    let mut indices = HashMap::new();
    for row in rows {
        let key = (row.from_id.clone(), row.to_id.clone());
        let index = *indices.entry(key).or_insert(unique.len());
        if index == unique.len() {
            unique.push(row);
        } else {
            let first = &mut unique[index];
            // ServeMux registrations for several HTTP methods share a
            // single endpoint. Retain the first site and each distinct verb.
            if let Some(item) = row.evidence.first() {
                let detail = &item.detail;
                if detail.split_once(' ').is_some_and(|(verb, _)| {
                    !verb.is_empty() && verb.bytes().all(|c| c.is_ascii_uppercase())
                }) && !first.evidence.iter().any(|e| e.detail == *detail)
                {
                    let mut evidence = first.evidence[0].clone();
                    evidence.detail.clone_from(detail);
                    first.evidence.push(evidence);
                }
            }
            if row.warning_codes.is_empty() && !first.warning_codes.is_empty() {
                first.confidence = row.confidence;
                first.reason = row.reason;
                first.resolution = row.resolution;
                first.warning_codes.clear();
            }
        }
    }
    unique
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct GoRoutes {
    named: Vec<Relation>,
    inline: Vec<Relation>,
    mask: Option<Vec<(usize, usize)>>,
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) -> Registered {
    let mut reg = Registered::default();
    let (mut named, mut inline, mut python) = (Vec::new(), Vec::new(), Vec::new());
    for f in &inv.files {
        match f.language.as_str() {
            "Go" if f.resolution.is_some() => {
                let mut slot = f.resolution.as_ref().unwrap().routes.lock().unwrap();
                if let Some(saved) = slot.take() {
                    if let Some(mask) = saved.mask {
                        reg.masks.insert(f.path.clone(), mask);
                    }
                    named.extend(saved.named);
                    inline.extend(saved.inline);
                } else {
                    let (n, i, failures) = (named.len(), inline.len(), reg.failures.len());
                    go(f, &mut reg, &mut named, &mut inline);
                    if failures == reg.failures.len() {
                        *slot = Some(GoRoutes {
                            named: named[n..].to_vec(),
                            inline: inline[i..].to_vec(),
                            mask: reg.masks.get(&f.path).cloned(),
                        });
                    }
                }
            }
            "Go" => go(f, &mut reg, &mut named, &mut inline),
            "Python" => tornado(f, &mut python),
            _ => {}
        }
    }
    for list in [&mut named, &mut python] {
        list.sort_by(|a, b| (&a.to_id, &a.from_id).cmp(&(&b.to_id, &b.from_id)));
    }
    for r in prefer_placed(named)
        .into_iter()
        .chain(prefer_placed(inline))
        .chain(crate::edges::routes::python::django(inv))
        .chain(python)
        .chain(crate::edges::routes::python::direct(inv))
        .chain(crate::edges::routes::csharp::direct(inv))
        .chain(crate::edges::routes::controllers::laravel(inv))
        .chain(crate::edges::routes::controllers::rails(inv))
        .chain(crate::edges::routes::js::direct(inv))
    {
        if r.reason != INLINE && r.warning_codes.is_empty() {
            reg.handled
                .insert(r.to_id["external:route:".len()..].to_string());
        }
        emit(r)
    }
    reg
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn serve_mux_patterns_and_placement() {
        assert_eq!(mux_path("POST example.com/x"), Some("/x"));
        assert_eq!(mux_path("GET /files/{name...}"), Some("/files/{name...}"));
        for invalid in ["get /x", "GET /{a...}/b", "GET /a/{$}/b", "GET /{1}"] {
            assert_eq!(mux_path(invalid), None);
        }
        let s = Symbol::default();
        let rows = prefer_placed(vec![
            edge(&s, "/a", NAMED, true),
            edge(&s, "/b", NAMED, true),
            edge(&s, "/a", NAMED, false),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].resolution, "exact");
        assert_eq!(rows[1].warning_codes, ["ROUTE_PREFIX_UNRESOLVED"]);
    }
    #[test]
    fn routes_respect_function_scope_and_named_handler_order() {
        let mut inv = Inventory {
            key: "local/unit".into(),
            ..Default::default()
        };
        let mut f = File {
            path: "a.go".into(),
            language: "Go".into(),
            content: br#"package example
import "net/http"
func handler(w http.ResponseWriter, r *http.Request) {}
func first() {
 mux := http.NewServeMux()
 mux.HandleFunc("/z",func(){})
 wrap(mux)
}
func second() {
 mux := http.NewServeMux()
 mux.HandleFunc("/a",handler)
 httptest.NewServer(mux)
}
"#
            .to_vec(),
            ..Default::default()
        };
        f.symbols = crate::symbols::records(&inv.key, &f, crate::parse(&f).entities);
        inv.files.push(f);
        let mut rows = Vec::new();
        let reg = resolve(&inv, &mut |r| rows.push(r));
        assert_eq!(rows.len(), 2);
        assert!(rows[0].from_id.ends_with(":function:handler"));
        assert!(rows[1].from_id.ends_with(":function:first"));
        assert_eq!(rows[1].warning_codes, ["ROUTE_PREFIX_UNRESOLVED"]);
        assert!(reg.handled.contains("/a"));
        assert_eq!(reg.masks["a.go"].len(), 2);
    }
}
