//! Group and parse Go files by directory and package clause. Each file
//! retains its own source, imports, call-site coordinates and masks.
use super::*;
use crate::syntax::go_dispatch::Projection;
use std::collections::BTreeMap;

pub(crate) fn go_package_key(f: &File) -> (&str, &str) {
    let dir = f.path.rsplit_once('/').map_or("", |(d, _)| d);
    std::str::from_utf8(&f.content)
        .ok()
        .and_then(parse_package_name)
        .map_or(("\0", &f.path), |name| (dir, name))
}

// Group sources before parsing. A group may share declarations only after
// checking each file's package clause against its syntax tree.
fn parse_package_name(src: &str) -> Option<&str> {
    fn skip(mut rest: &str) -> Option<&str> {
        loop {
            rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
            if let Some(line) = rest.strip_prefix("//") {
                rest = line.split_once('\n')?.1;
            } else if let Some(block) = rest.strip_prefix("/*") {
                rest = block.split_once("*/")?.1;
            } else {
                return Some(rest);
            }
        }
    }
    let after = skip(src.strip_prefix('\u{feff}').unwrap_or(src))?.strip_prefix("package")?;
    let rest = skip(after)?;
    if rest.len() == after.len()
        || !rest.starts_with(|c| c == '_' || unicode_ident::is_xid_start(c))
    {
        return None;
    }
    let end = rest
        .find(|c| !unicode_ident::is_xid_continue(c))
        .unwrap_or(rest.len());
    let name = &rest[..end];
    (name != "_").then_some(name)
}

/// Run the same package resolver after all sibling declarations have
/// their final IDs. Reuse the clean, unmasked trees for dispatch with the
/// resolved spans. No tree (or borrowed node) survives this worker.
pub(crate) fn project_go_package(mut files: Vec<(&mut File, Tree)>, full: bool, sites: bool) {
    // The worker supplies the same path order as resolve_packages.
    let mut results: Vec<_> = files.iter().map(|_| GoRoutes::default()).collect();
    let active = !files
        .iter()
        .all(|(f, _)| f.call_exclusions.excludes_go_routes());
    if active {
        let inputs: Vec<_> = files.iter().map(|(file, _)| &**file).collect();
        let trees: Vec<_> = files.iter().map(|(_, tree)| tree).collect();
        resolve_package(&inputs, Some(&trees), &mut results);
    }
    for ((file, tree), result) in files.iter_mut().zip(&results) {
        crate::process_guarded(file, |file| {
            Projection::prepare(file, tree, result.mask.as_deref().unwrap_or_default(), full);
            if full {
                if file.cached {
                    // Restore only the transient local reader. Serialized scopes,
                    // bindings by value and declaration IDs stay authoritative.
                    crate::syntax::local_bindings::project(file, tree);
                } else if let Some((_, backend)) = crate::syntax::families::lookup(&file.language) {
                    backend.project(file, tree, sites);
                }
            }
        });
    }
    if active && files.iter().all(|(file, _)| !file.skip) {
        if let Some(anchor) = files.first().and_then(|(file, _)| Projection::get(file)) {
            let paths = files.iter().map(|(f, _)| f.path.clone()).collect();
            *anchor
                .package
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(Box::new((paths, results)));
        }
    }
}

fn prepared(files: &[&File]) -> Option<Vec<GoRoutes>> {
    let anchor = Projection::get(files.first()?)?;
    let (paths, results) = *anchor
        .package
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()?;
    paths
        .iter()
        .eq(files.iter().map(|f| &f.path))
        .then_some(results)
}

pub(in crate::syntax::registrations) fn resolve_packages(
    inv: &Inventory,
    reg: &mut Registered,
    named: &mut Vec<Relation>,
    inline: &mut Vec<Relation>,
    calls: &mut Vec<Relation>,
) {
    let mut packages = BTreeMap::new();
    for f in inv.files.iter().filter(|f| f.language == "Go" && !f.skip) {
        packages
            .entry(go_package_key(f))
            .or_insert_with(Vec::new)
            .push(f);
    }
    for mut files in packages.into_values() {
        // A sibling without calls can still declare a handler or an
        // initializer. Skip only when the entire package excludes routes.
        if files.iter().all(|f| f.call_exclusions.excludes_go_routes()) {
            continue;
        }
        files.sort_unstable_by_key(|f| &f.path);
        let results = prepared(&files).unwrap_or_else(|| {
            let mut results: Vec<_> = files.iter().map(|_| GoRoutes::default()).collect();
            resolve_package(&files, None, &mut results);
            results
        });
        for (f, result) in files.iter().zip(results) {
            named.extend(result.named);
            inline.extend(result.inline);
            calls.extend(result.calls);
            if let Some(mask) = result.mask {
                reg.masks.insert(f.path.clone(), mask);
            }
            reg.failures.extend(result.failures);
        }
    }
}

enum View<'a> {
    Declared(&'a Tree),
    Parsed(Tree),
}

pub(super) struct Source<'a> {
    pub slot: usize,
    pub file: &'a File,
    pub src: &'a str,
    pub imports: HashMap<&'a str, &'static str>,
    // Distinguish equal byte offsets in siblings without changing source spans.
    pub base: usize,
    tree: View<'a>,
}

impl Source<'_> {
    pub fn root(&self) -> Node {
        self.tree.root()
    }

    pub(super) fn project_dispatch(&self, result: &GoRoutes) {
        if let (View::Parsed(tree), Some(masks)) = (&self.tree, &result.mask) {
            Projection::apply_routes(self.file, tree, masks);
        }
    }
}

impl View<'_> {
    fn root(&self) -> Node {
        let tree = match self {
            View::Declared(tree) => *tree,
            View::Parsed(tree) => tree,
        };
        unsafe { ts_tree_root_node(tree.0) }
    }
}

fn resolve_package(files: &[&File], trees: Option<&[&Tree]>, out: &mut [GoRoutes]) {
    let mut sources = Vec::new();
    let mut base = 0;
    let mut parser = None;
    for (slot, &file) in files.iter().enumerate() {
        let Ok(src) = std::str::from_utf8(&file.content) else {
            continue;
        };

        let tree = if let Some(&tree) = trees.and_then(|trees| trees.get(slot)) {
            View::Declared(tree)
        } else {
            let Some(mut tree) = parser
                .get_or_insert_with(|| Parser::new(unsafe { tree_sitter_go() }))
                .parse(&file.content)
            else {
                // A timed-out parser must not continue the unfinished input on its next call.
                parser = None;
                fail(
                    &mut out[slot],
                    file,
                    "E_PARSE_ERROR",
                    "Go route parser did not complete",
                );
                continue;
            };
            if unsafe { ts_tree_root_node(tree.0) }.has_error() {
                if let Some(retry) = crate::syntax::go_gap::retry_new_expression(&file.content) {
                    tree = retry;
                }
            }
            View::Parsed(tree)
        };
        let root = tree.root();
        let unit = Source {
            slot,
            file,
            src,
            imports: go_imports(root, src),
            base,
            tree,
        };
        base += src.len() + 1;
        let parsed_name = child_of_type(root, b"package_clause")
            .and_then(|clause| child_of_type(clause, b"package_identifier"))
            .map(|ident| &src[ident.start()..ident.end()]);
        if root.has_error() || parsed_name.is_none() || parsed_name != parse_package_name(src) {
            // Recover only local HTTP registrations. Never export the broken
            // file's names, writes or router state to a healthy sibling.
            resolve_sources(vec![unit], out, true);
        } else {
            sources.push(unit);
        }
    }
    if !sources.is_empty() {
        resolve_sources(sources, out, false);
    }
}

pub(super) fn fail(out: &mut GoRoutes, file: &File, code: &str, detail: &str) {
    out.mask = Some(vec![(0, file.content.len())]);
    out.failures.push(Diagnostic {
        code: code.into(),
        severity: "warning".into(),
        file_path: file.path.clone(),
        effect_on_semantic_completeness: if code == "E_PARSE_ERROR" {
            "Go route binding parse failed; only conservative named-handler token recovery retained and generic route-literal fallback omitted".into()
        } else {
            "Go route analysis exceeded its work budget; affected HANDLES_ROUTE relations and literal fallback omitted".into()
        },
        effect_scope: "file".into(),
        detail: detail.into(),
        ..Default::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_refreshes_after_separate_package_walk() {
        // Exercise the fallback for a group over the worker limit without
        // allocating a multi-megabyte package in the unit test.
        let mut file = File {
            path: "app/client.go".into(),
            language: "Go".into(),
            content: b"package app\nimport \"net/http\"\nfunc fetch() { http.Get(\"/x\") }\n"
                .to_vec(),
            ..File::default()
        };
        let tree = cached_go_tree(&file).expect("clean Go input");
        Projection::prepare(&mut file, &tree, &[], true);
        drop(tree);
        let mut rows = [GoRoutes::default()];
        resolve_package(&[&file], None, &mut rows);
        let spans = rows[0].mask.as_deref().expect("HTTP argument mask");
        assert!(!spans.is_empty());
        let projection = Projection::get(&file).expect("dispatch projection");
        assert!(projection.take(&[]).is_none());
        let facts = projection.take(spans).expect("matching dispatch");
        assert_eq!(
            facts.packages.get("app/client.go").map(String::as_str),
            Some("app")
        );
        assert!(projection.take(spans).is_none());
    }
}
