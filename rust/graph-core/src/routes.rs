// Route registrations precede the per-symbol literal scan. The scan must
// ignore registration arguments even when no local handler can be named.
use super::{
    tree_sitter_go, ts_node_end_point, ts_node_start_point, ts_tree_root_node, Node, Parser,
};
use crate::model::*;
use regex::Regex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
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

#[derive(Default)]
pub(crate) struct Registered {
    pub masks: HashMap<String, Vec<(usize, usize)>>,
    pub handled: HashSet<String>,
    pub rederived: HashSet<String>,
    #[cfg(test)]
    pub rederived_packages: Vec<(String, String)>,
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
    pkg_fp: [u8; 32],
    named: Vec<Relation>,
    inline: Vec<Relation>,
    calls: Vec<Relation>,
    mask: Option<Vec<(usize, usize)>>,
    #[serde(default)]
    failures: Vec<Diagnostic>,
}

impl GoRoutes {
    fn is_empty(&self) -> bool {
        self.named.is_empty()
            && self.inline.is_empty()
            && self.calls.is_empty()
            && self.mask.is_none()
            && self.failures.is_empty()
    }
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) -> Registered {
    let mut reg = Registered::default();
    let (mut named, mut inline, mut calls, mut python) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut go_packages: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (idx, f) in inv.files.iter().enumerate() {
        match f.language.as_str() {
            "Go" => {
                go_packages
                    .entry(go_routes::package_key(f))
                    .or_default()
                    .push(idx);
            }
            "Python" => tornado(f, &mut python),
            _ => {}
        }
    }
    for (pkg_key, indices) in go_packages {
        let pkg_files: Vec<&File> = indices.iter().map(|&i| &inv.files[i]).collect();
        let pkg_fp = go_routes::package_fingerprint(&pkg_files);
        let cache_hit = pkg_files.iter().all(|f| {
            f.resolution.as_ref().is_some_and(|state| {
                state
                    .routes
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|saved| saved.pkg_fp == pkg_fp)
            })
        });
        if cache_hit {
            for f in &pkg_files {
                if let Some(state) = &f.resolution {
                    if let Some(saved) = state.routes.lock().unwrap().as_ref() {
                        if let Some(mask) = &saved.mask {
                            reg.masks.insert(f.path.clone(), mask.clone());
                        }
                        reg.failures.extend(saved.failures.iter().cloned());
                        named.extend(saved.named.iter().cloned());
                        inline.extend(saved.inline.iter().cloned());
                        calls.extend(saved.calls.iter().cloned());
                    }
                }
            }
            continue;
        }
        let has_hint = go_routes::package_has_route_hint(&pkg_files);
        let had_prior_routes = pkg_files.iter().any(|f| {
            f.resolution.as_ref().is_some_and(|state| {
                state
                    .routes
                    .lock()
                    .ok()
                    .is_some_and(|guard| guard.as_ref().is_some_and(|saved| !saved.is_empty()))
            })
        });
        if has_hint || had_prior_routes {
            #[cfg(test)]
            reg.rederived_packages.push(pkg_key);
            #[cfg(not(test))]
            let _ = pkg_key;
            for f in &pkg_files {
                reg.rederived.insert(f.path.clone());
            }
        }
        let failures_before = reg.failures.len();
        let pkg_out = go_routes::resolve_package(&pkg_files, &mut reg);
        let new_failures: Vec<Diagnostic> = reg.failures[failures_before..].to_vec();
        for (f, out) in pkg_files.iter().zip(pkg_out.per_file) {
            if let Some(state) = &f.resolution {
                let mut slot = state.routes.lock().unwrap();
                let file_failures: Vec<Diagnostic> = new_failures
                    .iter()
                    .filter(|d| d.file_path == f.path)
                    .cloned()
                    .collect();
                *slot = Some(GoRoutes {
                    pkg_fp,
                    named: out.named.clone(),
                    inline: out.inline.clone(),
                    calls: out.calls.clone(),
                    mask: reg.masks.get(&f.path).cloned(),
                    failures: file_failures,
                });
            }
            named.extend(out.named);
            inline.extend(out.inline);
            calls.extend(out.calls);
        }
    }
    for list in [&mut named, &mut python] {
        list.sort_by(|a, b| (&a.to_id, &a.from_id).cmp(&(&b.to_id, &b.from_id)));
    }
    calls.sort_by(|a, b| (&a.from_id, &a.to_id).cmp(&(&b.from_id, &b.to_id)));
    calls.dedup_by(|a, b| a.from_id == b.from_id && a.to_id == b.to_id);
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
    for r in calls {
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
        assert_eq!(reg.masks["a.go"].len(), 2);
    }
}
