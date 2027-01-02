//! Resolve Ruby SQL and outbound requests from the same isolated syntax tree.
//! Mounted by both engines so each uses its own node and record types.
use super::{diagnostic, tree_sitter_ruby, ts_tree_root_node, Node, Parser};
use crate::edges::{append_evidence, routes, services, sql_tables};
use crate::model::{Diagnostic, Evidence, File, Relation};
use crate::sql_catalog::Catalog;
use crate::sql_statement as statement;
use std::collections::HashMap;

#[path = "ruby_links/http.rs"]
mod http;
#[path = "ruby_links/literals.rs"]
mod literals;

// Parentheses may contain comments without supplying an argument.
// A block (including &block in the argument list) is never transparent.
fn empty_call(call: Node) -> bool {
    !call.has_error()
        && call.field(b"block").is_none()
        && call
            .field(b"arguments")
            .is_none_or(|args| args.children().into_iter().all(|n| n.ty() == b"comment"))
}

// Single-expression grouping and a zero-argument freeze preserve the
// receiver. A sequence may change bindings, so never pick its last item.
fn unwrapped(mut node: Node, src: &[u8]) -> Option<Node> {
    loop {
        match node.ty() {
            b"parenthesized_statements" => {
                let mut expressions = node.children().into_iter().filter(|n| n.ty() != b"comment");
                node = expressions.next()?;
                if expressions.next().is_some() {
                    return None;
                }
            }
            b"call"
                if node
                    .field(b"method")
                    .is_some_and(|m| m.text(src) == b"freeze") =>
            {
                if !empty_call(node) {
                    return None;
                }
                node = node.field(b"receiver")?;
            }
            _ => return Some(node),
        }
    }
}

// Fast only needs masks where the route scanner could produce a
// handler. Reuse its candidate matcher, then let the tree decide
// which calls are outbound. Full also needs SQL and argument-less syntax.
fn needs_tree(src: &[u8], full: bool) -> bool {
    if !src.iter().any(|c| matches!(c, b'"' | b'\'' | b'%' | b'<')) {
        return false;
    }
    full || (src.contains(&b'(') && routes::route_call().is_match(&String::from_utf8_lossy(src)))
}

/// Return the byte ranges of client calls to exclude from route inference
/// in fast and full. Only full supplies a catalog and emits dependencies.
pub(crate) fn resolve(
    file: &File,
    catalog: Option<&Catalog<'_>>,
    emit: &mut dyn FnMut(Relation),
) -> Result<Vec<(usize, usize)>, Diagnostic> {
    let src = file.content.as_slice();
    if !needs_tree(src, catalog.is_some()) {
        return Ok(Vec::new());
    }
    let mut parser = Parser::new(unsafe { tree_sitter_ruby() });
    let Some(tree) = parser.parse(src) else {
        let mut failure = diagnostic(
            &file.path,
            "E_PARSE_TIMEOUT",
            "Ruby system link scan exceeded 5s".into(),
        );
        failure.language = "Ruby".into();
        failure.effect_on_semantic_completeness = if catalog.is_some() {
            "Ruby SQL and HTTP dependencies may be missing and route inference may include client calls"
        } else {
            "Ruby route inference may include outbound client calls"
        }.into();
        return Err(failure);
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    // The file parser already reports E_PARSE_ERROR. Keep intact
    // statements in other parts of a recovered tree.
    let mut owners: Vec<_> = file
        .symbols
        .iter()
        .filter(|s| {
            catalog.is_some()
                && matches!(
                    s.kind.as_str(),
                    "class" | "method" | "function" | "task" | "test" | "module"
                )
        })
        .collect();
    owners.sort_by_key(|s| (s.source_start_byte, std::cmp::Reverse(s.source_end_byte)));
    // Jump past completed siblings when looking up the enclosing class.
    let mut parents = Vec::with_capacity(owners.len());
    let mut active: Vec<usize> = Vec::new();
    for (i, s) in owners.iter().enumerate() {
        while active
            .last()
            .is_some_and(|&j| owners[j].source_end_byte <= s.source_start_byte)
        {
            active.pop();
        }
        parents.push(active.last().copied());
        active.push(i);
    }
    let owner = |at: usize| {
        let mut i = owners
            .partition_point(|s| s.source_start_byte <= at)
            .checked_sub(1)?;
        while owners[i].source_end_byte <= at {
            i = parents[i]?;
        }
        Some(owners[i])
    };
    let mut links = Vec::new();
    let mut created = Vec::new();
    let sql = catalog.is_some_and(|index| !index.reads().is_empty());
    let mut requests = Vec::new();
    let mut clients = http::Bindings::for_file(root, src);
    let mut stack = vec![(root, literals::Use::Unknown)];
    let mut openings = std::collections::VecDeque::new();
    while let Some((node, used)) = stack.pop() {
        if node.ty() == b"ERROR"
            || (node.has_error()
                && matches!(
                    node.ty(),
                    b"assignment"
                        | b"operator_assignment"
                        | b"string"
                        | b"heredoc_body"
                        | b"binary"
                ))
        {
            continue;
        }
        clients.enter(node, src);
        match node.ty() {
            b"call" if !node.has_error() => {
                if let Some(request) = clients.request(node, src) {
                    // Mask only this call, leaving sibling registrations intact.
                    requests.push((node.start(), request.arguments.end()));
                    if catalog.is_some() {
                        if let Some(owner) = owner(node.start()).filter(|s| s.kind != "class") {
                            clients.targets(request, src, |method, value| {
                                services::http(owner, method, value, emit);
                            });
                        }
                    }
                }
            }
            b"class" if sql => {
                if let Some(site) = mapping(node, src) {
                    links.push(site);
                }
            }
            b"heredoc_beginning" if sql => openings.push_back((node, used)),
            b"heredoc_body" if sql => {
                if let Some((opening, context)) = openings.pop_front() {
                    literals::heredoc(opening, node, src, context, &mut created, &mut links);
                }
            }
            _ => {}
        }
        if sql && literals::expression(node, src, used, &mut stack, &mut created, &mut links) {
            continue;
        }
        let inner = if sql {
            literals::context(node, src, used)
        } else {
            used
        };
        let args = node.field(b"arguments");
        for child in node.children().into_iter().rev() {
            let context = if node.ty() != b"call" {
                inner
            } else if args.is_some_and(|a| a.start() == child.start()) {
                if sql && literals::query_arguments(node, child, src, inner, &mut stack) {
                    continue;
                }
                inner
            } else if matches!(child.ty(), b"block" | b"do_block") {
                literals::block_context(node, src)
            } else if sql {
                literals::receiver_context(node, src, used)
            } else {
                used
            };
            stack.push((child, context));
        }
    }
    let Some(catalog) = catalog else {
        return Ok(requests);
    };
    // A local CREATE hides only subsequent references to the same
    // qualified name in the same enclosing declaration.
    let mut local = HashMap::new();
    for (at, table) in &created {
        let from = owner(*at).map_or(&file.id, |s| &s.id);
        local
            .entry((from, table.as_slice()))
            .and_modify(|first: &mut usize| *first = (*first).min(*at))
            .or_insert(*at);
    }
    let mut seen = HashMap::new();
    let mut edges = Vec::new();
    let lines: Vec<_> = src
        .iter()
        .enumerate()
        .filter_map(|(i, c)| (*c == b'\n').then_some(i))
        .collect();
    for site in links {
        let mapped = site.kind == "orm_table";
        if !mapped
            && site
                .table
                .last()
                .is_some_and(|name| name.starts_with("sqlite_") || name.starts_with("pg_"))
        {
            continue;
        }
        let lookup = |parts: &[String]| {
            if mapped {
                catalog.reads().get(parts, &file.path)
            } else {
                catalog.lookup(parts, &file.path, site.kind)
            }
        };
        let Some(target) = lookup(&site.table).or_else(|| {
            if !mapped {
                return None;
            }
            lookup(
                &site
                    .table
                    .iter()
                    .map(|p| p.to_ascii_lowercase())
                    .collect::<Vec<_>>(),
            )
        }) else {
            continue;
        };
        let from = match owner(site.at) {
            Some(s) if !mapped || s.kind == "class" => &s.id,
            None if !mapped => &file.id,
            _ => continue,
        };
        if !mapped
            && local
                .get(&(from, site.table.as_slice()))
                .is_some_and(|at| *at < site.at)
        {
            continue;
        }
        let index = *seen.entry((from, target.id)).or_insert_with(|| {
            let mut edge = sql_tables::uses(from, &file.path, target, site.table.len() > 1);
            edge.reason = if mapped {
                "class maps the table by its literal name"
            } else {
                "SQL string in code names the table"
            }
            .into();
            edges.push(edge);
            edges.len() - 1
        });
        let line = lines.partition_point(|i| *i < site.at) + 1;
        append_evidence(
            &mut edges[index],
            Evidence::new(site.kind, &file.path, line, line, &site.table.join(".")),
        );
    }
    edges.into_iter().for_each(emit);
    Ok(requests)
}

struct Site {
    table: Vec<String>,
    kind: &'static str,
    at: usize,
}

fn mapping(class: Node, src: &[u8]) -> Option<Site> {
    let mut values = class.field(b"body")?.children().into_iter().filter(|n| {
        n.ty() == b"assignment"
            && n.field(b"left").is_some_and(|left| {
                left.ty() == b"call"
                    && left.field(b"receiver").is_some_and(|r| r.ty() == b"self")
                    && left
                        .field(b"method")
                        .is_some_and(|m| m.text(src) == b"table_name")
            })
    });
    let value = values.next()?.field(b"right")?;
    if values.next().is_some() {
        return None;
    }
    let name = literals::plain(unwrapped(value, src)?, src)?;
    if name.split('.').any(str::is_empty) {
        return None;
    }
    Some(Site {
        table: name.split('.').map(str::to_owned).collect(),
        kind: "orm_table",
        at: value.start(),
    })
}

#[cfg(test)]
mod tests {
    use super::needs_tree;

    #[test]
    fn ruby_fast_only_parses_possible_route_calls() {
        assert!(!needs_tree(
            br#"db.execute("SELECT * FROM authors")"#,
            false
        ));
        assert!(!needs_tree(br#"logger.info("hello")"#, false));
        assert!(needs_tree(br#"client.get ("/items")"#, false));
        assert!(needs_tree(br#"db.execute("SELECT * FROM authors")"#, true));
    }
}
