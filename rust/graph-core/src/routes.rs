// Route registrations precede the per-symbol literal scan. The scan must
// ignore registration arguments even when no local handler can be named.
use super::{
    tree_sitter_go, ts_node_end_point, ts_node_start_point, ts_tree_root_node, Node, Parser, Tree,
};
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
mod go_routes;
pub(super) use go_routes::go_route_callee;
pub(crate) use go_routes::package_key;

#[derive(Default)]
pub(crate) struct Registered {
    pub masks: HashMap<String, Vec<(usize, usize)>>,
    pub handled: HashSet<String>,
    // Paths a Python call took as data. They hide literals of tests alone.
    pub data: HashSet<String>,
    pub failures: Vec<Diagnostic>,
    // File passes read masks as well as the global handled set.
    pub changed_masks: HashSet<String>,
    #[cfg(test)]
    pub rederived_packages: Vec<(String, String)>,
}
const NAMED: &str = "Go net/http route registration resolved to local handler";
const INLINE: &str = "Go route registration with an inline handler; route composed from its router, attributed to the enclosing symbol";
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

// The call or tuple around a pattern and its target says whether it is a
// route: a routing call of Tornado, Starlette, aiohttp, Flask or Django, or a
// bare tuple of an application's route table. The arguments of any other
// call, such as `bus.subscribe("created", f)`, look the same between the
// parentheses.
fn registers_route(
    src: &str,
    found: &regex::Captures,
    target: &Symbol,
    aliases: &HashMap<&str, &str>,
    imports: &HashSet<&str>,
) -> bool {
    let (Some(all), Some(pattern)) = (found.get(0), found.get(1)) else {
        return false;
    };
    let pattern = pattern.as_str();
    let slash = pattern
        .trim_start_matches('^')
        .trim_start_matches('\\')
        .starts_with('/');
    // Tornado serves `api` as `/api`. Only its handler classes tell such a
    // tuple from any other pair of a string and a name.
    let handler = target.kind == "class" && target.signature.contains("Handler");
    let before = src[..all.start()].trim_end_matches([' ', '\t']);
    if before.ends_with([')', ']']) {
        return false;
    }
    let start = before
        .rfind(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
        .map_or(0, |i| {
            i + before[i..].chars().next().map_or(1, char::len_utf8)
        });
    let callee = &before[start..];
    let imported = |name| aliases.get(name).copied().unwrap_or(name);
    let (object, name) = match callee.rsplit_once('.') {
        Some((object, name)) => (imported(object), name),
        None => ("", imported(callee)),
    };
    match name {
        "" | "return" | "yield" | "in" | "and" | "or" | "not" | "else" => slash || handler,
        "url" | "URLSpec" | "Rule" => {
            // Any pattern will do for the frameworks that have these, as in
            // `url(r".*", Fallback)`.
            slash
                || handler
                || pattern.starts_with('^')
                || ["tornado", "django", "werkzeug"]
                    .iter()
                    .any(|name| imports.contains(name))
        }
        "Route"
        | "WebSocketRoute"
        | "Mount"
        | "mount"
        | "add_route"
        | "add_websocket_route"
        | "add_api_route"
        | "add_api_websocket_route"
        | "add_url_rule"
        | "add_get"
        | "add_post"
        | "add_put"
        | "add_patch"
        | "add_delete"
        | "add_head"
        | "add_options"
        | "add_view"
        | "add_subapp" => slash,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "view" => {
            slash && (object == "web" || object.ends_with(".web"))
        }
        _ => false,
    }
}

/// The top-level packages a Python file imports.
fn imported_packages(src: &str) -> HashSet<&str> {
    re!(r"(?m)^[ \t]*(?:from|import)[ \t]+([A-Za-z_]\w*)")
        .captures_iter(src)
        .filter_map(|c| Some(c.get(1)?.as_str()))
        .collect()
}

/// What `from module import name as alias` calls each alias.
fn import_aliases(src: &str) -> HashMap<&str, &str> {
    re!(r"(?m)^[ \t]*from[ \t]+[\w.]+[ \t]+import[ \t]*(\([^)]*\)|[^\n]*)")
        .captures_iter(src)
        .filter_map(|c| c.get(1))
        .flat_map(|names| {
            re!(r"\b([A-Za-z_]\w*)\s+as\s+([A-Za-z_]\w*)").captures_iter(names.as_str())
        })
        .filter_map(|c| Some((c.get(2)?.as_str(), c.get(1)?.as_str())))
        .collect()
}

/// The routes of a file. Returns where some other call takes a path as data,
/// for the scan for route-like literals to pass over: the same path may be a
/// real route anywhere else.
fn tornado(f: &File, out: &mut Vec<Relation>) -> Vec<(usize, usize, String)> {
    let mut data = Vec::new();
    let src = String::from_utf8_lossy(&f.content);
    let aliases = import_aliases(&src);
    let imports = imported_packages(&src);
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
        let path = crate::edges::routes::normalize(&format!("/{p}"));
        if registers_route(&src, &c, s, &aliases, &imports) {
            out.push(edge(s, &path, TORNADO, false));
        } else if let (Some(all), Some(pattern)) = (c.get(0), c.get(1)) {
            // The opening parenthesis stays, so the call remains a call.
            data.push((all.start() + 1, pattern.end() + 1, path));
        }
    }
    data
}

/// The literals of a Python test that repeat a path some call took as data,
/// such as `client.put("/a", "1")` beside `client.get("/a", key)`. A line
/// that registers a route keeps its own.
fn repeated(f: &File, data: &HashSet<String>) -> Vec<(usize, usize)> {
    if data.is_empty() || !crate::syntax::js_scopes::specs::test_path(&f.path) {
        return Vec::new();
    }
    let src = String::from_utf8_lossy(&f.content);
    re!(r#"["'](/[A-Za-z0-9_\-/{}\[\]:.]*)["']"#)
        .captures_iter(&src)
        .filter_map(|c| {
            let (all, path) = (c.get(0)?, c.get(1)?);
            let line = src[..all.start()].rfind('\n').map_or(0, |i| i + 1);
            let line = src[line..].lines().next()?.trim_start();
            let kept = line.starts_with('@') || line.contains("route(");
            (!kept && data.contains(&crate::edges::routes::normalize(path.as_str())))
                .then(|| (all.start(), all.end()))
        })
        .collect()
}

#[cfg(test)]
#[path = "routes/python_table_tests.rs"]
mod python_table_tests;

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

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct GoRoutes {
    package: [u8; 32],
    named: Vec<Relation>,
    inline: Vec<Relation>,
    calls: Vec<Relation>,
    mask: Option<Vec<(usize, usize)>>,
    failures: Vec<Diagnostic>,
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) -> Registered {
    let mut reg = Registered::default();
    let (mut named, mut inline, mut calls, mut python) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    go_routes::resolve_packages(inv, &mut reg, &mut named, &mut inline, &mut calls);
    for f in &inv.files {
        if f.language == "Python" {
            let data = tornado(f, &mut python);
            if !data.is_empty() {
                let spans = data.iter().map(|(a, b, _)| (*a, *b)).collect();
                reg.masks.insert(f.path.clone(), spans);
                reg.data.extend(data.into_iter().map(|(_, _, path)| path));
            }
        }
    }
    for f in &inv.files {
        if f.language == "Python" {
            let spans = repeated(f, &reg.data);
            if !spans.is_empty() {
                reg.masks.entry(f.path.clone()).or_default().extend(spans);
            }
        }
    }
    for list in [&mut named, &mut python] {
        list.sort_by(|a, b| (&a.to_id, &a.from_id).cmp(&(&b.to_id, &b.from_id)));
    }
    calls.sort_by(|a, b| (&a.from_id, &a.to_id).cmp(&(&b.from_id, &b.to_id)));
    // One edge per caller/handler pair, preserving each registration site
    // under the same evidence cap as ordinary call relations.
    calls.dedup_by(|next, first| {
        if next.from_id != first.from_id || next.to_id != first.to_id {
            return false;
        }
        for site in std::mem::take(&mut next.evidence) {
            crate::edges::append_evidence(first, site);
        }
        true
    });
    for r in prefer_placed(named)
        .into_iter()
        .chain(prefer_placed(inline))
        .chain(crate::edges::routes::python::django(inv))
        .chain(python)
        .chain(crate::edges::routes::python::direct(inv))
        .chain(crate::edges::routes::csharp::direct(inv))
        .chain(crate::edges::routes::controllers::laravel(
            inv,
            &mut reg.failures,
        ))
        .chain(crate::edges::routes::controllers::rails(inv))
        .chain(crate::edges::routes::js::direct(inv))
    {
        if r.reason != INLINE && r.warning_codes.is_empty() {
            reg.handled
                .insert(r.to_id["external:route:".len()..].to_string());
        }
        emit(r)
    }
    for r in calls {
        emit(r)
    }
    reg
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn per_function_scope_handled_set_and_masks() {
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
        let routes: Vec<_> = rows.iter().filter(|r| r.kind == "HANDLES_ROUTE").collect();
        let calls: Vec<_> = rows.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(routes.len(), 2);
        assert!(routes[0].from_id.ends_with(":function:handler"));
        assert!(routes[1].from_id.ends_with(":function:first"));
        assert_eq!(routes[1].warning_codes, ["ROUTE_PREFIX_UNRESOLVED"]);
        assert_eq!(calls.len(), 1);
        assert!(calls[0].from_id.ends_with(":function:second"));
        assert!(calls[0].to_id.ends_with(":function:handler"));
        assert!(reg.handled.contains("/a"));
        let spans: Vec<_> = reg.masks["a.go"]
            .iter()
            .map(|&(a, b)| &inv.files[0].content[a..b])
            .collect();
        assert_eq!(spans, [b"\"/z\"".as_slice(), b"\"/a\"", b"handler"]);
    }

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
        assert!(rows[0].warning_codes.is_empty());
        assert_eq!(rows[1].warning_codes, vec!["ROUTE_PREFIX_UNRESOLVED"]);
    }
}
