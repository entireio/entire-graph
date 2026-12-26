// Route registrations precede the per-symbol literal scan. The scan must
// ignore registration arguments even when no local handler can be named.
use super::{tree_sitter_go, ts_node_start_point, ts_tree_root_node, Node, Parser};
use crate::model::*;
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
struct RouterBinding<'a> {
    name: &'a str,
    end: usize,
    prefix: Option<String>,
    unplaced: bool,
    is_http: bool,
    decl_start: usize,
}

#[derive(Default)]
struct Routers<'a> {
    bindings: Vec<RouterBinding<'a>>,
}

impl<'a> Routers<'a> {
    fn expire(&mut self, offset: usize) {
        while self.bindings.last().is_some_and(|b| b.end <= offset) {
            self.bindings.pop();
        }
    }

    fn lookup(&self, receiver: &str) -> Option<&RouterBinding<'a>> {
        self.bindings.iter().rev().find(|b| b.name == receiver)
    }

    fn prefix(&self, receiver: &str) -> Option<(&str, bool, bool, usize)> {
        let b = self.lookup(receiver)?;
        Some((b.prefix.as_deref()?, b.unplaced, b.is_http, b.decl_start))
    }

    fn push_binding(
        &mut self,
        name: &'a str,
        end: usize,
        prefix: Option<String>,
        unplaced: bool,
        is_http: bool,
        decl_start: usize,
    ) {
        self.bindings.push(RouterBinding {
            name,
            end,
            prefix,
            unplaced,
            is_http,
            decl_start,
        });
    }

    fn group(
        &self,
        parent: &str,
        arg: Node,
        src: &str,
        locals: &[(&str, usize, Option<String>)],
        pkg_consts: &HashMap<&str, String>,
    ) -> Option<String> {
        let prefix = go_placement::eval_go_string(arg, src, locals, pkg_consts)?;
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

// Extract `(receiver, first_arg)` from a `<receiver>.Group(<arg>, ...)` call.
fn group_call_parts(node: Node, src: &str) -> Option<(Node, Node)> {
    let node = go_placement::unparen(node);
    if node.ty() != b"call_expression" {
        return None;
    }
    let fun = go_placement::unparen(node.field(b"function")?);
    if fun.ty() != b"selector_expression" {
        return None;
    }
    let sel = fun.field(b"field")?;
    if &src[sel.start()..sel.end()] != "Group" {
        return None;
    }
    let recv = go_placement::unparen(fun.field(b"operand")?);
    let first = go_placement::call_args(node).into_iter().next()?;
    Some((recv, first))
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
    let mut locals: Vec<(&str, usize, Option<String>)> = Vec::new();
    let mut budget = (1usize << 21) + 64 * src.len();
    let named_start = named.len();
    let mut spans = Vec::new();
    let mut candidates = Vec::new();
    let text = |n: Node| &src[n.start()..n.end()];
    let mut roots = HashSet::new();
    let mut placed_roots = HashSet::new();
    let mut unknown = HashSet::new();
    let mut scope_node = pending[0].0;
    let mut function_name = "";
    let malformed = scope_node.has_error();
    let emit_budget = |reg: &mut Registered, named: &mut Vec<Relation>| {
        named.truncate(named_start);
        reg.masks.insert(f.path.clone(), vec![(0, src.len())]);
        reg.failures.push(Diagnostic {
            code: "E_GO_ROUTE_BUDGET_EXCEEDED".into(),
            severity: "warning".into(),
            file_path: f.path.clone(),
            effect_on_semantic_completeness: "Go route analysis exceeded its work budget; HANDLES_ROUTE relations and literal fallback omitted for this file".into(),
            effect_scope: "file".into(),
            detail: "Scoped Go receiver and middleware resolution exhausted its bounded step budget".into(),
            ..Default::default()
        });
    };
    let Some(placements) = go_placement::Placements::collect(scope_node, src, &mut budget) else {
        emit_budget(reg, named);
        return;
    };
    let mut not_routers = HashSet::new();
    let mut clients = HashSet::new();
    for c in re!(r"\bvar\s+([A-Za-z_]\w*)\s*(?:=\s*&?|\*)?http\.Client\b").captures_iter(src) {
        clients.insert(c.get(1).unwrap().as_str());
    }
    let mut deferred_locals: Vec<(usize, &str, usize, Option<String>)> = Vec::new();
    let mut deferred_routers: Vec<(usize, &str, usize, Option<String>, bool, bool, usize)> =
        Vec::new();
    let mut deferred_unknowns: Vec<(usize, &str, bool)> = Vec::new();
    let mut deferred_roots: Vec<(usize, &str, bool)> = Vec::new();
    while let Some((n, mut end, mut depth)) = pending.pop() {
        routers.expire(n.start());
        while locals.last().is_some_and(|(_, e, _)| *e <= n.start()) {
            locals.pop();
        }
        // Apply bindings declared by short_var_declaration / var_spec / const_spec
        // once traversal advances past the declaration's RHS.
        while deferred_locals
            .last()
            .is_some_and(|(at, _, _, _)| n.start() >= *at)
        {
            if let Some((_, name, bend, val)) = deferred_locals.pop() {
                locals.push((name, bend, val));
            }
        }
        while deferred_routers
            .last()
            .is_some_and(|(at, _, _, _, _, _, _)| n.start() >= *at)
        {
            if let Some((_, name, bend, prefix, unplaced, is_http, decl_start)) =
                deferred_routers.pop()
            {
                routers.push_binding(name, bend, prefix, unplaced, is_http, decl_start);
            }
        }
        while deferred_unknowns
            .last()
            .is_some_and(|(at, _, _)| n.start() >= *at)
        {
            if let Some((_, name, add)) = deferred_unknowns.pop() {
                if add {
                    unknown.insert(name);
                } else {
                    unknown.remove(name);
                }
            }
        }
        while deferred_roots
            .last()
            .is_some_and(|(at, _, _)| n.start() >= *at)
        {
            if let Some((_, name, add)) = deferred_roots.pop() {
                if add {
                    roots.insert(name);
                } else {
                    roots.remove(name);
                }
            }
        }
        if go_placement::is_scope_node(n.ty()) {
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
        if !go_placement::charge(&mut budget, steps) {
            emit_budget(reg, named);
            return;
        }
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
                locals.clear();
                deferred_locals.clear();
                deferred_routers.clear();
                deferred_unknowns.clear();
                deferred_roots.clear();
                unknown.clear();
                scope_node = n;
                function_name = n.field(b"name").map(text).unwrap_or("");
                // Seed package-level typed/constructed routers so functions can use them
                // while still allowing local parameters/variables to shadow them.
                for pkg in &placements.pkg_routers {
                    if pkg.fw == "http" {
                        roots.insert(pkg.name);
                        routers.push_binding(
                            pkg.name,
                            end,
                            Some(String::new()),
                            true,
                            true,
                            pkg.decl_start,
                        );
                    } else {
                        routers.push_binding(
                            pkg.name,
                            end,
                            Some(String::new()),
                            pkg.unplaced,
                            false,
                            pkg.decl_start,
                        );
                    }
                }
            }
            b"var_spec" if !function_name.is_empty() => {
                let names = go_placement::spec_name_nodes(n, src);
                let vals = n
                    .field(b"value")
                    .map(go_placement::list_items)
                    .unwrap_or_default();
                let is_local_declared = |id: &str| locals.iter().any(|(l, _, _)| *l == id);
                let typed_root = n
                    .field(b"type")
                    .and_then(|t| go_placement::param_root_type(t, src, &placements.imports));
                for (i, (name, decl_start)) in names.iter().enumerate() {
                    if *name == "_" {
                        continue;
                    }
                    deferred_locals.push((n.end(), name, end, None));
                    if let Some(&r) = vals.get(i).filter(|_| names.len() == vals.len()) {
                        let right = go_placement::unparen(r);
                        if let Some((grp_recv, grp_arg)) = group_call_parts(right, src) {
                            let parent_info = if grp_recv.ty() == b"identifier" {
                                routers
                                    .prefix(text(grp_recv))
                                    .filter(|&(_, _, _, ds)| {
                                        !placements.rewritten_decls.contains(&ds)
                                    })
                                    .map(|(p, unp, ih, _)| (p, unp, ih))
                            } else if let Some((field, fw)) = go_placement::field_router(
                                grp_recv,
                                src,
                                &placements.router_fields,
                                is_local_declared,
                            ) {
                                (!placements.hidden_fields.contains(field)).then_some((
                                    "",
                                    true,
                                    fw == "http",
                                ))
                            } else {
                                None
                            };
                            let (prefix, unplaced, is_http) = match parent_info {
                                Some((parent, unp, ih)) => (
                                    routers.group(
                                        parent,
                                        grp_arg,
                                        src,
                                        &locals,
                                        &placements.pkg_consts,
                                    ),
                                    unp,
                                    ih,
                                ),
                                None => (None, false, false),
                            };
                            deferred_routers.push((
                                n.end(),
                                name,
                                end,
                                prefix,
                                unplaced,
                                is_http,
                                *decl_start,
                            ));
                            deferred_unknowns.push((n.end(), name, false));
                        } else if let Some((fw, _)) = go_placement::constructor_framework(
                            right,
                            src,
                            &placements.imports,
                            is_local_declared,
                        ) {
                            if fw == "http" {
                                let hidden = placements.hidden.contains(decl_start);
                                let served = placements.served.contains(decl_start);
                                let placed = !hidden
                                    && (served || !mux_escapes(scope_node, src, name, n.end()));
                                deferred_roots.push((n.end(), name, true));
                                deferred_unknowns.push((n.end(), name, hidden));
                                deferred_routers.push((
                                    n.end(),
                                    name,
                                    end,
                                    (!hidden).then(String::new),
                                    !placed,
                                    true,
                                    *decl_start,
                                ));
                                if placed {
                                    placed_roots.insert(*name);
                                }
                            } else {
                                let prefix = placements.mounted_path(*decl_start);
                                deferred_routers.push((
                                    n.end(),
                                    name,
                                    end,
                                    prefix,
                                    false,
                                    false,
                                    *decl_start,
                                ));
                                deferred_unknowns.push((n.end(), name, false));
                            }
                        } else if right.ty() == b"identifier" {
                            if let Some(src_b) = routers.lookup(text(right)) {
                                let mut prefix = src_b.prefix.clone();
                                if placements.hidden.contains(decl_start)
                                    || placements.hidden.contains(&src_b.decl_start)
                                    || placements.rewritten_decls.contains(&src_b.decl_start)
                                {
                                    prefix = None;
                                }
                                deferred_routers.push((
                                    n.end(),
                                    name,
                                    end,
                                    prefix,
                                    src_b.unplaced,
                                    src_b.is_http,
                                    *decl_start,
                                ));
                                deferred_unknowns.push((n.end(), name, false));
                                if src_b.is_http {
                                    deferred_roots.push((n.end(), name, true));
                                }
                            }
                        } else if right.ty() == b"selector_expression" {
                            if let Some((field, fw)) = go_placement::field_router(
                                right,
                                src,
                                &placements.router_fields,
                                is_local_declared,
                            ) {
                                let prefix =
                                    (!placements.hidden_fields.contains(field)).then(String::new);
                                let is_http = fw == "http";
                                deferred_routers.push((
                                    n.end(),
                                    name,
                                    end,
                                    prefix,
                                    true,
                                    is_http,
                                    *decl_start,
                                ));
                                deferred_unknowns.push((n.end(), name, false));
                                if is_http {
                                    deferred_roots.push((n.end(), name, true));
                                }
                            }
                        }
                    } else if let Some((fw, unplaced)) = typed_root {
                        let is_http = fw == "http";
                        deferred_routers.push((
                            n.end(),
                            name,
                            end,
                            Some(String::new()),
                            unplaced,
                            is_http,
                            *decl_start,
                        ));
                        deferred_unknowns.push((n.end(), name, false));
                        if is_http {
                            deferred_roots.push((n.end(), name, true));
                        }
                    }
                }
            }
            b"const_spec" if !function_name.is_empty() => {
                let names = go_placement::spec_name_nodes(n, src);
                let vals = n
                    .field(b"value")
                    .map(go_placement::list_items)
                    .unwrap_or_default();
                for (i, (cname, _)) in names.iter().enumerate() {
                    let val = vals
                        .get(i)
                        .filter(|_| names.len() == vals.len())
                        .and_then(|v| {
                            go_placement::eval_go_string(*v, src, &locals, &placements.pkg_consts)
                        });
                    deferred_locals.push((n.end(), cname, end, val));
                }
            }
            b"range_clause" | b"type_switch_statement" | b"receive_statement" => {
                if let Some((true, names, _)) = go_placement::scope_decl_nodes(n, src) {
                    for (name, _) in names {
                        locals.push((name, end, None));
                    }
                }
            }
            b"short_var_declaration" | b"assignment_statement" => {
                let is_short = n.ty() == b"short_var_declaration";
                let lhs = n
                    .field(b"left")
                    .map(go_placement::list_items)
                    .unwrap_or_default();
                let rhs = n
                    .field(b"right")
                    .map(go_placement::list_items)
                    .unwrap_or_default();
                let is_local_declared = |id: &str| locals.iter().any(|(l, _, _)| *l == id);
                if lhs.len() == 1 && rhs.len() == 1 {
                    let left = go_placement::unparen(lhs[0]);
                    let right = go_placement::unparen(rhs[0]);
                    let name = text(left);
                    let decl_start = if is_short {
                        left.start()
                    } else {
                        routers.lookup(name).map_or(left.start(), |b| b.decl_start)
                    };
                    placed_roots.remove(name);
                    not_routers.remove(name);
                    if is_short && left.ty() == b"identifier" {
                        deferred_locals.push((n.end(), name, end, None));
                    }
                    let apply_at = if is_short { n.end() } else { n.start() };
                    // Case 1: <recv>.Group(<arg>)
                    if let Some((grp_recv, grp_arg)) = group_call_parts(right, src) {
                        let parent_info = if grp_recv.ty() == b"identifier" {
                            routers
                                .prefix(text(grp_recv))
                                .filter(|&(_, _, _, ds)| !placements.rewritten_decls.contains(&ds))
                                .map(|(p, unp, ih, _)| (p, unp, ih))
                        } else if let Some((field, fw)) = go_placement::field_router(
                            grp_recv,
                            src,
                            &placements.router_fields,
                            is_local_declared,
                        ) {
                            if placements.hidden_fields.contains(field) {
                                None
                            } else {
                                Some(("", true, fw == "http"))
                            }
                        } else {
                            None
                        };
                        let (prefix, unplaced, is_http) = match parent_info {
                            Some((parent, unp, ih)) => (
                                routers.group(
                                    parent,
                                    grp_arg,
                                    src,
                                    &locals,
                                    &placements.pkg_consts,
                                ),
                                unp,
                                ih,
                            ),
                            None => (None, false, false),
                        };
                        if is_short {
                            deferred_routers
                                .push((apply_at, name, end, prefix, unplaced, is_http, decl_start));
                            deferred_unknowns.push((apply_at, name, false));
                        } else {
                            routers.push_binding(name, end, prefix, unplaced, is_http, decl_start);
                            unknown.remove(name);
                        }
                    } else if let Some((fw, _)) = go_placement::constructor_framework(
                        right,
                        src,
                        &placements.imports,
                        is_local_declared,
                    ) {
                        if fw == "http" {
                            let hidden = placements.hidden.contains(&decl_start);
                            let served = placements.served.contains(&decl_start);
                            let placed =
                                !hidden && (served || !mux_escapes(scope_node, src, name, n.end()));
                            if is_short {
                                deferred_roots.push((apply_at, name, true));
                                deferred_unknowns.push((apply_at, name, hidden));
                                deferred_routers.push((
                                    apply_at,
                                    name,
                                    end,
                                    (!hidden).then(String::new),
                                    !placed,
                                    true,
                                    decl_start,
                                ));
                            } else {
                                roots.insert(name);
                                unknown.remove(name);
                                if hidden {
                                    unknown.insert(name);
                                }
                                routers.push_binding(
                                    name,
                                    end,
                                    (!hidden).then(String::new),
                                    !placed,
                                    true,
                                    decl_start,
                                );
                            }
                            if placed {
                                placed_roots.insert(name);
                            }
                        } else {
                            // A mountable router that escapes to return or Mount/StripPrefix
                            // gets its placement from Placements::collect.
                            let prefix = placements.mounted_path(decl_start);
                            if is_short {
                                deferred_routers
                                    .push((apply_at, name, end, prefix, false, false, decl_start));
                                deferred_unknowns.push((apply_at, name, false));
                            } else {
                                routers.push_binding(name, end, prefix, false, false, decl_start);
                                unknown.remove(name);
                            }
                        }
                    } else if right.ty() == b"selector_expression" {
                        // Alias of a struct-field router, e.g. `r := s.router`.
                        if let Some((field, fw)) = go_placement::field_router(
                            right,
                            src,
                            &placements.router_fields,
                            is_local_declared,
                        ) {
                            let prefix =
                                (!placements.hidden_fields.contains(field)).then(|| String::new());
                            let is_http = fw == "http";
                            if is_short {
                                deferred_routers
                                    .push((apply_at, name, end, prefix, true, is_http, decl_start));
                                deferred_unknowns.push((apply_at, name, false));
                                if is_http {
                                    deferred_roots.push((apply_at, name, true));
                                }
                            } else {
                                routers.push_binding(name, end, prefix, true, is_http, decl_start);
                                unknown.remove(name);
                                if is_http {
                                    roots.insert(name);
                                }
                            }
                        } else {
                            if is_short {
                                deferred_unknowns.push((apply_at, name, true));
                                deferred_roots.push((apply_at, name, false));
                            } else {
                                unknown.insert(name);
                                roots.remove(name);
                            }
                        }
                    } else if right.ty() == b"identifier" {
                        // Alias of a local router/group/ServeMux variable, e.g. `alias := api` or `a := m`.
                        if let Some(src_b) = routers.lookup(text(right)) {
                            let mut prefix = src_b.prefix.clone();
                            let unplaced = src_b.unplaced;
                            let is_http = src_b.is_http;
                            if placements.hidden.contains(&decl_start)
                                || placements.hidden.contains(&src_b.decl_start)
                                || placements.rewritten_decls.contains(&src_b.decl_start)
                            {
                                prefix = None;
                            } else if let Some(mounted) = placements.mounted_path(decl_start) {
                                if !mounted.is_empty() {
                                    prefix = Some(mounted);
                                }
                            }
                            if is_short {
                                deferred_routers.push((
                                    apply_at, name, end, prefix, unplaced, is_http, decl_start,
                                ));
                                deferred_unknowns.push((apply_at, name, false));
                                if is_http {
                                    deferred_roots.push((apply_at, name, true));
                                }
                            } else {
                                routers
                                    .push_binding(name, end, prefix, unplaced, is_http, decl_start);
                                unknown.remove(name);
                                if is_http {
                                    roots.insert(name);
                                }
                            }
                        } else {
                            if is_short {
                                deferred_unknowns.push((apply_at, name, true));
                                deferred_roots.push((apply_at, name, false));
                            } else {
                                unknown.insert(name);
                                roots.remove(name);
                            }
                        }
                    } else if re!(r"^&?[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?\{").is_match(text(right)) {
                        not_routers.insert(name);
                    } else if text(right).contains('(') {
                        if is_short {
                            deferred_unknowns.push((apply_at, name, true));
                            deferred_roots.push((apply_at, name, false));
                        } else {
                            unknown.insert(name);
                            roots.remove(name);
                        }
                    }
                } else {
                    for item in lhs {
                        let item = go_placement::unparen(item);
                        if item.ty() == b"identifier" {
                            let name = text(item);
                            if is_short {
                                deferred_locals.push((n.end(), name, end, None));
                                deferred_unknowns.push((n.end(), name, true));
                                deferred_roots.push((n.end(), name, false));
                            } else {
                                unknown.insert(name);
                                roots.remove(name);
                            }
                        }
                    }
                }
            }
            b"parameter_declaration" => {
                if let Some(t) = n.field(b"type") {
                    let nodes = go_placement::param_nodes(n, src);
                    let in_body = n.start()
                        >= scope_node
                            .field(b"body")
                            .map_or(scope_node.end(), |b| b.start());
                    let in_receiver = scope_node
                        .field(b"receiver")
                        .is_some_and(|r| n.start() >= r.start() && n.end() <= r.end());
                    for (pname, decl_start) in nodes {
                        if pname == "_" {
                            continue;
                        }
                        locals.push((pname, end, None));
                        if in_body {
                            // func_literal parameter: preserve Route/Group binding
                            // pushed at the enclosing call, otherwise shadow locally.
                            if !routers
                                .lookup(pname)
                                .is_some_and(|b| b.decl_start == decl_start)
                            {
                                routers.push_binding(pname, end, None, false, false, decl_start);
                            }
                            continue;
                        }
                        if in_receiver {
                            continue;
                        }
                        if let Some((fw, type_unplaced)) =
                            go_placement::param_root_type(t, src, &placements.imports)
                        {
                            if fw == "http" {
                                let hidden = placements.hidden.contains(&decl_start);
                                let served = placements.served.contains(&decl_start);
                                if hidden {
                                    unknown.insert(pname);
                                } else {
                                    roots.insert(pname);
                                    if served {
                                        placed_roots.insert(pname);
                                    }
                                }
                                routers.push_binding(
                                    pname,
                                    end,
                                    (!hidden).then(|| String::new()),
                                    !served,
                                    true,
                                    decl_start,
                                );
                            } else {
                                let prefix = (!placements.hidden.contains(&decl_start))
                                    .then(|| String::new());
                                let unplaced = type_unplaced
                                    || placements.unplaced_params.contains(&decl_start);
                                routers
                                    .push_binding(pname, end, prefix, unplaced, false, decl_start);
                                unknown.remove(pname);
                            }
                        } else if matches!(
                            text(t),
                            "*gin.Context" | "*fiber.Ctx" | "*echo.Context" | "*http.Client"
                        ) {
                            not_routers.insert(pname);
                        } else if (text(t).contains('.') || text(t).contains("Group"))
                            && !routers.bindings.iter().any(|b| b.name == pname)
                        {
                            unknown.insert(pname);
                        } else {
                            let bare = text(t).trim_start_matches('*');
                            let is_builtin = matches!(
                                bare,
                                "string"
                                    | "bool"
                                    | "error"
                                    | "any"
                                    | "byte"
                                    | "rune"
                                    | "int"
                                    | "int8"
                                    | "int16"
                                    | "int32"
                                    | "int64"
                                    | "uint"
                                    | "uint8"
                                    | "uint16"
                                    | "uint32"
                                    | "uint64"
                                    | "uintptr"
                                    | "float32"
                                    | "float64"
                                    | "complex64"
                                    | "complex128"
                            );
                            if !is_builtin
                                && !bare.is_empty()
                                && !bare.contains(['.', '[', '(', '{', ' '])
                                && !routers.bindings.iter().any(|b| b.name == pname)
                            {
                                // Unqualified local parameter type (e.g. *Router, *Echo):
                                // keep the long-standing root heuristic.
                                routers.push_binding(
                                    pname,
                                    end,
                                    Some(String::new()),
                                    false,
                                    false,
                                    decl_start,
                                );
                            }
                        }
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
        let is_local_declared = |id: &str| locals.iter().any(|(l, _, _)| *l == id);
        if matches!(
            method,
            "Group" | "Route" | "Mount" | "PathPrefix" | "StripPrefix"
        ) {
            if first.ty() != b"func_literal" {
                spans.push((first.start(), first.end()));
            }
            if matches!(method, "Route" | "Group") {
                if let Some(closure) = args.iter().copied().find(|n| n.ty() == b"func_literal") {
                    if let Some(param) = closure
                        .field(b"parameters")
                        .and_then(|p| p.children().first().copied())
                        .and_then(|p| go_placement::param_nodes(p, src).into_iter().next())
                    {
                        let recv_node = (fun.ty() == b"selector_expression")
                            .then(|| fun.field(b"operand"))
                            .flatten()
                            .map(go_placement::unparen);
                        let (parent, unplaced, is_http) = if let Some(rn) = recv_node {
                            if rn.ty() == b"identifier" {
                                match routers.prefix(text(rn)) {
                                    Some((p, unp, ih, ds))
                                        if !placements.rewritten_decls.contains(&ds)
                                            && !placements.hidden.contains(&ds) =>
                                    {
                                        (Some(p), unp, ih)
                                    }
                                    _ => (None, false, false),
                                }
                            } else if let Some((field, fw)) = go_placement::field_router(
                                rn,
                                src,
                                &placements.router_fields,
                                is_local_declared,
                            ) {
                                if placements.hidden_fields.contains(field) {
                                    (None, false, false)
                                } else {
                                    (Some(""), true, fw == "http")
                                }
                            } else {
                                (None, false, false)
                            }
                        } else {
                            (None, false, false)
                        };
                        let prefix = parent.and_then(|p| {
                            if first.ty() == b"func_literal" {
                                Some(p.to_owned())
                            } else {
                                routers.group(p, first, src, &locals, &placements.pkg_consts)
                            }
                        });
                        routers.push_binding(
                            param.0,
                            closure.end(),
                            prefix,
                            unplaced,
                            is_http,
                            param.1,
                        );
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
        let fun_u = go_placement::unparen(fun);
        let recv_node = (fun_u.ty() == b"selector_expression")
            .then(|| fun_u.field(b"operand"))
            .flatten()
            .map(go_placement::unparen);
        let chained_parts = recv_node.and_then(|rn| group_call_parts(rn, src));
        let field_info = recv_node.and_then(|rn| {
            go_placement::field_router(rn, src, &placements.router_fields, is_local_declared)
        });
        if recv.is_empty()
            || unknown.contains(recv)
            || chained_parts.is_none()
                && recv.contains('.')
                && field_info.is_none()
                && recv != "http"
        {
            continue;
        }
        if let Some((field, _)) = field_info {
            if placements.hidden_fields.contains(field) {
                continue;
            }
        }
        // Check if a local router/group/ServeMux binding is hidden, shadowed
        // (prefix: None), or was rewritten/addressed inside a closure.
        if chained_parts.is_none() && field_info.is_none() {
            if let Some(b) = routers.lookup(recv) {
                if b.prefix.is_none()
                    || placements.hidden.contains(&b.decl_start)
                    || placements.rewritten_decls.contains(&b.decl_start)
                {
                    continue;
                }
            }
        }
        let path = match go_placement::eval_go_string(arg, src, &locals, &placements.pkg_consts) {
            Some(p) => p,
            None => continue,
        };
        let is_pkg_http = recv == "http" && !is_local_declared("http");
        let is_http = is_pkg_http
            || roots.contains(recv)
            || field_info.is_some_and(|(_, fw)| fw == "http")
            || (chained_parts.is_none() && routers.lookup(recv).is_some_and(|b| b.is_http));
        let verb = if is_http {
            path.split_once([' ', '\t'])
                .filter(|(method, _)| method.bytes().all(|c| c.is_ascii_uppercase()))
                .map(|p| p.0)
        } else {
            None
        };
        let composed;
        let binding_unplaced;
        let path = if is_http {
            let Some(path) = mux_path(&path) else {
                continue;
            };
            binding_unplaced = if is_pkg_http {
                false
            } else if field_info.is_some() {
                true
            } else if let Some(b) = routers.lookup(recv) {
                b.unplaced
            } else {
                !placed_roots.contains(recv)
            };
            path
        } else {
            let (prefix, unp) = if let Some((grp_recv, grp_arg)) = chained_parts {
                let parent_info = if grp_recv.ty() == b"identifier" {
                    let gname = text(grp_recv);
                    routers
                        .prefix(gname)
                        .filter(|&(_, _, _, ds)| {
                            !placements.hidden.contains(&ds)
                                && !placements.rewritten_decls.contains(&ds)
                        })
                        .map(|(p, unp, _, _)| (p, unp))
                } else if let Some((field, _fw)) = go_placement::field_router(
                    grp_recv,
                    src,
                    &placements.router_fields,
                    is_local_declared,
                ) {
                    if placements.hidden_fields.contains(field) {
                        None
                    } else {
                        Some(("", true))
                    }
                } else {
                    None
                };
                match parent_info {
                    Some((parent, unp)) => (
                        routers.group(parent, grp_arg, src, &locals, &placements.pkg_consts),
                        unp,
                    ),
                    None => (None, false),
                }
            } else if field_info.is_some() {
                (Some(String::new()), true)
            } else {
                match routers.prefix(recv) {
                    Some((p, unp, _, ds)) if !placements.rewritten_decls.contains(&ds) => {
                        (Some(p.to_owned()), unp)
                    }
                    _ => (None, false),
                }
            };
            let Some(prefix) = prefix else {
                continue;
            };
            if !path.starts_with('/') {
                continue;
            }
            binding_unplaced = unp;
            composed = crate::edges::routes::join(&prefix, &path);
            &composed
        };
        if !path.starts_with('/') || is_http && order == 2 || malformed && !is_http {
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
        let unplaced = binding_unplaced;
        let detail = verb.map_or_else(|| path.to_string(), |v| format!("{v} {path}"));
        if let Some(s) = handler(f, h) {
            let kind = match order {
                0 => "go_http_handle_func",
                1 => "go_http_handler_func",
                _ if chained_parts.is_some() => "go_router_group_method",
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
