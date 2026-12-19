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
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($p).unwrap());
        &*RE
    }};
}
#[derive(Default)]
pub(crate) struct Registered {
    pub masks: HashMap<String, Vec<(usize, usize)>>,
    pub handled: HashSet<String>,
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
        out.push(edge(s, &format!("/{p}"), TORNADO, false));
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
fn go(f: &File, reg: &mut Registered, named: &mut Vec<Relation>, inline: &mut Vec<Relation>) {
    let Ok(src) = std::str::from_utf8(&f.content) else {
        return;
    };
    if !re!(r"\b(?:HandleFunc|Handle|MethodFunc|Method|GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|CONNECT|TRACE|Get|Post|Put|Patch|Delete|Head|Options|Connect|Trace|Any|All|Group|Route|Mount|PathPrefix|StripPrefix)\s*\(").is_match(src){return}
    let mut parser = Parser::new(unsafe { tree_sitter_go() });
    let Some(tree) = parser.parse(&f.content) else {
        return;
    };
    let mut pending = vec![unsafe { ts_tree_root_node(tree.0) }];
    let mut spans = Vec::new();
    let mut candidates = Vec::new();
    let text = |n: Node| &src[n.start()..n.end()];
    let mut values = None;
    let mut roots = HashSet::new();
    let mut unknown = HashSet::new();
    let mut scope = src;
    let mut function_name = "";
    let mut parameters = 0;
    let mut fields = HashSet::new();
    while let Some(n) = pending.pop() {
        if n.ty() == b"comment" {
            spans.push((n.start(), n.end()));
            continue;
        }
        pending.extend(n.children().into_iter().rev());
        match n.ty() {
            b"function_declaration" | b"method_declaration" => {
                roots.clear();
                unknown.clear();
                scope = text(n);
                function_name = n.field(b"name").map(text).unwrap_or("");
                parameters = 0;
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
                    if text(right).starts_with("http.NewServeMux(") {
                        roots.insert(text(left));
                        unknown.remove(text(left));
                    } else if text(right).contains('(') {
                        unknown.insert(text(left));
                        roots.remove(text(left));
                    }
                }
            }
            b"parameter_declaration" => {
                if let (Some(name), Some(t)) = (n.field(b"name"), n.field(b"type")) {
                    if text(t).ends_with("http.ServeMux") {
                        // A helper invoked with distinct routers has no single placement.
                        let args = src
                            .match_indices(&format!("{function_name}("))
                            .filter(|(i, _)| !src[..*i].ends_with("func "))
                            .filter_map(|(i, _)| {
                                src[i + function_name.len() + 1..]
                                    .split(')')
                                    .next()?
                                    .split(',')
                                    .nth(parameters)
                            })
                            .map(str::trim)
                            .collect::<HashSet<_>>();
                        if args.len() > 1 {
                            unknown.insert(text(name));
                        } else {
                            roots.insert(text(name));
                        }
                    } else if text(t).contains('.') || text(t).contains("Group") {
                        unknown.insert(text(name));
                    }
                }
            }
            _ => {}
        }
        if n.ty() == b"parameter_declaration" {
            parameters += 1;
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
            continue;
        }
        if matches!(
            name,
            "http.Get"
                | "http.Post"
                | "http.Head"
                | "http.PostForm"
                | "http.NewRequest"
                | "http.NewRequestWithContext"
                | "httptest.NewRequest"
                | "httptest.NewRequestWithContext"
        ) {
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
        if recv.is_empty()
            || unknown.contains(recv)
            || recv.contains('.') && !fields.contains(recv.rsplit('.').next().unwrap())
        {
            continue;
        }
        let raw = text(arg);
        let path =
            if raw.starts_with(['"', '\x60']) && raw.ends_with(['"', '\x60']) && !raw.contains('+')
            {
                raw[1..raw.len() - 1].to_owned()
            } else if order == 2 && !raw.starts_with(['"', '\x60']) {
                continue;
            } else {
                let Some(p) = expression(raw, values.get_or_insert_with(|| constants(src))) else {
                    continue;
                };
                p
            };
        let http = recv == "http" || roots.contains(recv) || recv.contains('.');
        let path = if http {
            path.split_ascii_whitespace().last().unwrap_or("")
        } else {
            &path
        };
        if !path.starts_with('/') || http && order == 2 {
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
            && !scope.contains(&format!("{recv}.ServeHTTP("))
            && !scope.contains(&format!("NewServer({recv})"))
            && !scope.contains(&format!("NewTLSServer({recv})"))
            && !scope.contains(&format!("NewUnstartedServer({recv})"))
            && !scope.contains(&format!(", {recv})"))
            && !scope.contains(&format!("Handler: {recv}"));
        if let Some(s) = handler(f, h) {
            named.push(edge(s, path, NAMED, unplaced));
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
            candidates.push((is_name, order, n.start(), edge(s, path, INLINE, unplaced)));
        }
    }
    if !spans.is_empty() {
        reg.masks.insert(f.path.clone(), spans);
    }
    candidates.sort_by_key(|x| (x.0, x.1, x.2));
    inline.extend(candidates.into_iter().map(|x| x.3));
}
pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) -> Registered {
    let mut reg = Registered::default();
    let (mut named, mut inline, mut python) = (Vec::new(), Vec::new(), Vec::new());
    for f in &inv.files {
        match f.language.as_str() {
            "Go" => go(f, &mut reg, &mut named, &mut inline),
            "Python" => tornado(f, &mut python),
            _ => {}
        }
    }
    for list in [&mut named, &mut python] {
        list.sort_by(|a, b| (&a.to_id, &a.from_id).cmp(&(&b.to_id, &b.from_id)));
    }
    for r in named.into_iter().chain(inline).chain(python) {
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
