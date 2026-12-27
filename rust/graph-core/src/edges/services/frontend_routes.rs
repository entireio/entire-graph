//! Frontend HTTP calls bound to the backend route handler that serves them.
//! The call and the route are read from the parse tree; the call's method
//! must equal the route's, and a parameter segment of the route (`:id`,
//! `{id}`, `<id>`) takes one literal or one interpolated segment of the
//! call. A name in the URL is text only when it binds to a file-level
//! `const` string declared once, in the same file or exported by a relative
//! module the file imports it from. No edge when the URL names a host, when
//! more than one segment is computed, or when more than one route could
//! serve the call, including a route of unknown method another scan found.
use crate::model::{Inventory, Symbol};
use crate::syntax::http_routes::{self, Facts, Part};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Debug, PartialEq)]
enum Segment {
    Text(String),
    /// A route parameter, or a call's interpolated segment.
    Any,
}

/// Call-to-handler bindings, and the pairs the shared endpoint join must not
/// emit because the tree shows another method or another possible route.
#[derive(Default)]
pub(super) struct Resolved {
    pub(super) edges: BTreeSet<(String, String, String)>,
    pub(super) refused: HashSet<(String, String)>,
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

struct Scanned<'a> {
    paths: HashSet<&'a str>,
    facts: HashMap<&'a str, Facts>,
}

/// The one module file a relative import specifier names, if there is one.
fn module<'a>(from: &str, spec: &str, files: &HashSet<&'a str>) -> Option<&'a str> {
    if !spec.starts_with("./") && !spec.starts_with("../") {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for p in spec.split('/') {
        match p {
            "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    let base = parts.join("/");
    let mut found = ["", ".ts", ".js", ".tsx", ".jsx", "/index.ts", "/index.js"]
        .iter()
        .filter_map(|ext| files.get(format!("{base}{ext}").as_str()).copied());
    let one = found.next()?;
    found.next().is_none().then_some(one)
}

/// What a name in a URL binds to: the text of a constant, or None.
fn constant(path: &str, facts: &Facts, name: &str, all: &Scanned) -> Option<String> {
    if facts.declared.get(name) != Some(&1) {
        return None;
    }
    if let Some((text, _)) = facts.constants.get(name) {
        return Some(text.clone());
    }
    let (spec, imported) = facts.imports.get(name)?;
    let target = all.facts.get(module(path, spec, &all.paths)?)?;
    match target.constants.get(imported) {
        Some((text, true)) if target.declared.get(imported) == Some(&1) => Some(text.clone()),
        _ => None,
    }
}

/// The segments of a call's URL; None when it names a host, does not start
/// with a path, or computes more than one segment.
fn call_segments(path: &str, facts: &Facts, url: &[Part], all: &Scanned) -> Option<Vec<Segment>> {
    const HOLE: char = '\u{0}';
    let mut text = String::new();
    for part in url {
        match part {
            Part::Text(t) if t.contains(HOLE) => return None,
            Part::Text(t) => text.push_str(t),
            Part::Name(n) => match constant(path, facts, n, all) {
                Some(t) if !t.contains(HOLE) => text.push_str(&t),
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
    let mut all = Scanned {
        paths: files.keys().copied().collect(),
        facts: HashMap::new(),
    };
    // Only a file that may call or serve is read, and the modules it
    // imports from, which may declare its base URL.
    let mut pending: Vec<&str> = files
        .values()
        .filter(|f| {
            let has = |w: &[u8]| f.content.windows(w.len()).any(|x| x == w);
            has(b"fetch") || has(b"axios") || has(b"express")
        })
        .map(|f| f.path.as_str())
        .collect();
    let mut first = true;
    while !pending.is_empty() {
        let mut next = Vec::new();
        for path in pending {
            if all.facts.contains_key(path) {
                continue;
            }
            let Some(found) = http_routes::scan(files[path]) else {
                continue;
            };
            if first {
                next.extend(
                    found
                        .imports
                        .values()
                        .filter_map(|(spec, _)| module(path, spec, &all.paths)),
                );
            }
            all.facts.insert(path, found);
        }
        first = false;
        pending = next;
    }
    let facts = &all.facts;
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
            routes.push((r.method.as_str(), route_segments(&r.path), handler));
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
            let Some(caller) = enclosing(&f.symbols, c.start) else {
                continue;
            };
            let Some(segments) = call_segments(&f.path, found, &c.url, &all) else {
                continue;
            };
            let fits = |r: &Option<Vec<Segment>>| r.as_ref().is_none_or(|r| serves(r, &segments));
            let candidates: Vec<_> = routes
                .iter()
                .filter(|(method, r, _)| *method == c.method && fits(r))
                .collect();
            let unknown = others.iter().any(fits);
            for (_, r, handler) in &routes {
                if let (Some(h), Some(r)) = (handler, r) {
                    if serves(r, &segments) {
                        out.refused.insert((caller.id.clone(), (*h).to_owned()));
                    }
                }
            }
            if let ([(_, Some(_), Some(h))], false) = (candidates.as_slice(), unknown) {
                if *h != caller.id {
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
    for (caller, handler, _) in &out.edges {
        out.refused.remove(&(caller.clone(), handler.clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(facts: &Facts, url: Vec<Part>) -> Option<Vec<Segment>> {
        let all = Scanned {
            paths: HashSet::new(),
            facts: HashMap::new(),
        };
        call_segments("web/a.ts", facts, &url, &all)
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
