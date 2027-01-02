//! Frontend HTTP calls bound to the backend route handler that serves them.
//! The call and the route are read from the parse tree; the call's method
//! must equal the route's, and a parameter segment of the route (`:id`,
//! `{id}`, `<id>`) takes one literal or one interpolated segment of the
//! call. A name in the URL is text only when it binds to a `const` string
//! declared once in the same file. The pass only adds edges: an edge only
//! when exactly one route in the repository may serve the call, counting
//! every route any scan found, of any form and with or without a method,
//! and a literal route segment as one an interpolated segment may name. It
//! never changes the shared-endpoint join. No edge when the URL names a host
//! or computes more than one segment.
use crate::model::{Inventory, Symbol};
use crate::syntax::http_routes::{self, Facts, Part};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Debug, PartialEq)]
enum Segment {
    Text(String),
    /// A route parameter, or a call's interpolated segment.
    Any,
}

/// Call-to-handler bindings the shared endpoint join does not make.
#[derive(Default)]
pub(super) struct Resolved {
    pub(super) edges: BTreeSet<(String, String, String)>,
}

/// The segments of a route path; None for a form that is not one fixed
/// segment per name (wildcards, optional or pattern parameters).
fn route_segments(path: &str) -> Option<Vec<Segment>> {
    let name = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let rest = path.strip_prefix('/')?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.is_empty() {
        return Some(Vec::new());
    }
    rest.split('/')
        .map(|s| {
            let param = s.strip_prefix(':').filter(|n| name(n)).is_some()
                || s.strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .is_some_and(name)
                || s.strip_prefix('<')
                    .and_then(|s| s.strip_suffix('>'))
                    .is_some_and(|s| {
                        s.split_once(':')
                            .map_or(name(s), |(t, n)| name(t) && name(n))
                    });
            if param {
                Some(Segment::Any)
            } else if !s.is_empty() && !s.contains(|c: char| "*?()+:{}<>[]$".contains(c)) {
                Some(Segment::Text(s.to_owned()))
            } else {
                None
            }
        })
        .collect()
}

/// What a name in a URL binds to: the text of a constant declared once in
/// the file, or None.
fn constant<'a>(facts: &Facts, name: &str, src: &'a [u8]) -> Option<&'a str> {
    if facts.declared.get(name) != Some(&1) {
        return None;
    }
    facts.constants.get(name)?.0.read(src)
}

/// The segments of a call's URL; None when it names a host, does not start
/// with a path, or computes more than one segment.
fn call_segments(facts: &Facts, url: &[Part], src: &[u8]) -> Option<Vec<Segment>> {
    const HOLE: char = '\u{0}';
    let mut text = String::new();
    for part in url {
        match part {
            Part::Text(span) => {
                let t = span.read(src)?;
                if t.contains(HOLE) {
                    return None;
                }
                text.push_str(t);
            }
            Part::Name(n) => match constant(facts, n, src) {
                Some(t) if !t.contains(HOLE) => text.push_str(t),
                Some(_) => return None,
                None => text.push(HOLE),
            },
            Part::Value => text.push(HOLE),
        }
    }
    let text = text.split(['?', '#']).next().unwrap_or_default();
    if text.starts_with("//") || !text.starts_with('/') {
        return None;
    }
    let rest = &text[1..];
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.is_empty() {
        return Some(Vec::new());
    }
    let mut holes = 0;
    let segments = rest
        .split('/')
        .map(|s| {
            if s == HOLE.to_string() {
                holes += 1;
                Some(Segment::Any)
            } else if !s.is_empty() && !s.contains(HOLE) {
                Some(Segment::Text(s.to_owned()))
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()?;
    (holes <= 1).then_some(segments)
}

/// Whether `route` may serve `call`: an interpolated segment of the call may
/// name a literal segment of the route too.
fn may_serve(route: &[Segment], call: &[Segment]) -> bool {
    route.len() == call.len()
        && route
            .iter()
            .zip(call)
            .all(|pair| !matches!(pair, (Segment::Text(r), Segment::Text(c)) if r != c))
}

fn serves(route: &[Segment], call: &[Segment]) -> bool {
    route.len() == call.len()
        && route.iter().zip(call).all(|pair| match pair {
            (Segment::Any, _) => true,
            (Segment::Text(r), Segment::Text(c)) => r == c,
            (Segment::Text(_), Segment::Any) => false,
        })
}

/// The innermost function or method of `symbols` around byte `at`.
fn enclosing(symbols: &[Symbol], at: usize) -> Option<&Symbol> {
    symbols
        .iter()
        .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
        .filter(|s| s.source_start_byte <= at && at < s.source_end_byte)
        .min_by_key(|s| s.source_end_byte - s.source_start_byte)
}

/// Bind the tree-read calls of `inv`. `others` are route endpoints with
/// their handlers found by other scans; a route that is not one of the
/// tree-read ones has an unknown method and could serve any call it fits.
pub(super) fn resolve<'a>(
    inv: &Inventory,
    others: impl Iterator<Item = (&'a str, &'a str)>,
) -> Resolved {
    let mut out = Resolved::default();
    let files: HashMap<&str, &crate::model::File> = inv
        .files
        .iter()
        .filter(|f| matches!(f.language.as_str(), "JavaScript" | "TypeScript"))
        .map(|f| (f.path.as_str(), f))
        .collect();
    // Only a file that may call or serve is read.
    let facts: HashMap<&str, std::sync::Arc<Facts>> = files
        .iter()
        .filter_map(|(path, f)| Some((*path, http_routes::scan(f)?)))
        .collect();
    let facts = &facts;
    // (method, segments, handler) of each tree-read route; a handler that is
    // not exactly one top-level function of the file is None.
    let mut routes = Vec::new();
    let mut tree_handlers = HashSet::new();
    for f in &inv.files {
        let Some(found) = facts.get(f.path.as_str()) else {
            continue;
        };
        for r in &found.routes {
            let mut named = f.symbols.iter().filter(|s| {
                s.name == r.handler && s.kind == "function" && s.container_id.is_empty()
            });
            let handler = match (named.next(), named.next()) {
                (Some(s), None) if found.declared.get(&r.handler) == Some(&1) => {
                    Some(s.id.as_str())
                }
                _ => None,
            };
            if let Some(h) = handler {
                tree_handlers.insert(h);
            }
            // A route the tree cannot split may serve any call of its method.
            routes.push((
                r.method.as_str(),
                r.path.read(&f.content).and_then(route_segments),
                handler,
            ));
        }
    }
    let others: Vec<_> = others
        .filter(|(_, id)| !tree_handlers.contains(id))
        .map(|(path, _)| route_segments(path))
        .collect();
    for f in &inv.files {
        let Some(found) = facts.get(f.path.as_str()) else {
            continue;
        };
        for c in &found.calls {
            // A request outside every function is the file's own, as the
            // engine records other module-level calls.
            let file = Symbol {
                id: f.id.clone(),
                ..Default::default()
            };
            let caller = enclosing(&f.symbols, c.start).unwrap_or(&file);
            let Some(segments) = call_segments(found, &c.url, &f.content) else {
                continue;
            };
            let fits =
                |r: &Option<Vec<Segment>>| r.as_ref().is_none_or(|r| may_serve(r, &segments));
            let candidates: Vec<_> = routes
                .iter()
                .filter(|(method, r, _)| *method == c.method && fits(r))
                .collect();
            let unknown = others.iter().any(fits);
            if let ([(_, Some(r), Some(h))], false) = (candidates.as_slice(), unknown) {
                if *h != caller.id && serves(r, &segments) {
                    let path = format!(
                        "{} /{}",
                        c.method,
                        segments
                            .iter()
                            .map(|s| match s {
                                Segment::Text(t) => t.as_str(),
                                Segment::Any => "*",
                            })
                            .collect::<Vec<_>>()
                            .join("/")
                    );
                    out.edges.insert((caller.id.clone(), (*h).to_owned(), path));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use crate::model::File;

    fn restored(path: &str, src: &str) -> File {
        let mut file = File {
            path: path.into(),
            id: path.into(),
            language: "JavaScript".into(),
            content: src.as_bytes().to_vec(),
            ..File::default()
        };
        let facts = http_routes::scan(&file).unwrap();
        file.project(crate::next::Projection::Http(facts));
        let data = http_routes::cached(&file).unwrap();
        file.facts = None;
        http_routes::restore(&mut file, &data);
        assert!(file.projection().is_some());
        file
    }

    fn server(path: &str, method: &str, handler: &str) -> File {
        let src = format!(
            "const app=express(); function {handler}() {{}} app.{method}('/users', {handler});"
        );
        let mut file = restored(path, &src);
        file.symbols.push(Symbol {
            id: handler.into(),
            name: handler.into(),
            kind: "function".into(),
            ..Symbol::default()
        });
        file
    }

    #[test]
    fn guarded_http_projection_rejoins_current_handlers_and_competitors() {
        let client = restored("client.js", "const path='/users'; fetch(path);");
        let mut inv = Inventory {
            files: vec![client, server("server.js", "get", "first")],
            ..Inventory::default()
        };
        let edges = |inv: &Inventory| resolve(inv, std::iter::empty()).edges;
        let expected =
            |name: &str| BTreeSet::from([("client.js".into(), name.into(), "GET /users".into())]);
        assert_eq!(edges(&inv), expected("first"));
        inv.files[1] = server("server.js", "post", "second");
        assert!(edges(&inv).is_empty());
        inv.files[1] = server("server.js", "get", "second");
        assert_eq!(edges(&inv), expected("second"));
        assert!(resolve(&inv, [("/users", "other")].into_iter())
            .edges
            .is_empty());
        inv.files.push(server("competitor.js", "get", "third"));
        assert!(edges(&inv).is_empty());
        inv.files.pop();
        inv.files[1].symbols.clear();
        assert!(edges(&inv).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(facts: &Facts, url: Vec<Part>) -> Option<Vec<Segment>> {
        call_segments(
            facts,
            &url,
            crate::syntax::http_routes::Literal::SOURCE.as_bytes(),
        )
    }

    #[test]
    fn frontend_call_matches_one_parameter_segment_and_only_literal_bases() {
        let any = Segment::Any;
        let text = |s: &str| Segment::Text(s.into());
        for path in ["/u/:id", "/u/{id}", "/u/<id>", "/u/<int:id>"] {
            assert_eq!(route_segments(path), Some(vec![text("u"), any.clone()]));
        }
        for path in ["/u/:id?", "/u/*", "u/x", "/u//x"] {
            assert_eq!(route_segments(path), None, "{path}");
        }
        let mut facts = Facts::default();
        facts.constants.insert("API".into(), ("/api".into(), false));
        facts
            .constants
            .insert("HOST".into(), ("https://h/api".into(), false));
        facts.constants.insert("TWICE".into(), ("/b".into(), false));
        facts
            .declared
            .extend([("API".into(), 1), ("HOST".into(), 1), ("TWICE".into(), 2)]);
        let name = |n: &str| Part::Name(n.into());
        let lit = |t: &str| Part::Text(t.into());
        let users = call(
            &facts,
            vec![name("API"), lit("/users/"), Part::Value, lit("?x=1")],
        );
        assert_eq!(users, Some(vec![text("api"), text("users"), any.clone()]));
        let route = route_segments("/api/users/:id").unwrap();
        assert!(serves(&route, users.as_ref().unwrap()));
        // An interpolated segment may name a literal route segment too, so
        // `/api/users/me` is a second route that may serve the call.
        assert!(may_serve(
            &route_segments("/api/users/me").unwrap(),
            users.as_ref().unwrap()
        ));
        assert!(!serves(
            &route_segments("/api/users/me").unwrap(),
            users.as_ref().unwrap()
        ));
        // Another host, a base declared twice, two computed segments, a
        // segment mixing text and a value.
        assert_eq!(call(&facts, vec![name("HOST"), lit("/users")]), None);
        assert_eq!(call(&facts, vec![name("TWICE"), lit("/users")]), None);
        assert_eq!(
            call(&facts, vec![lit("/u/"), Part::Value, lit("/"), Part::Value]),
            None
        );
        assert_eq!(call(&facts, vec![lit("/u/x"), Part::Value]), None);
        assert_eq!(call(&facts, vec![lit("//h/u")]), None);
    }
}
