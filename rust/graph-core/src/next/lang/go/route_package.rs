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
        #[cfg(test)]
        super::tests::ROUTE_PARSES.set(super::tests::ROUTE_PARSES.get() + 1);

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

#[cfg(test)]
mod package_tests {
    fn resolve_package(files: &[&File], out: &mut [GoRoutes], limit: Option<usize>) {
        let prior = TEST_LIMIT.replace(limit);
        super::resolve_package(files, None, out);
        TEST_LIMIT.set(prior);
    }

    use super::*;
    use sha2::{Digest, Sha256};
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
    #[test]
    fn editing_one_file_keeps_other_package_routes() {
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
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv, 1 << 20);
        let mut rows = Vec::new();
        let reg = resolve(&inv, &mut |r| rows.push(r));
        assert!(reg.failures.is_empty());
        assert!(reg.masks.contains_key("pkg_a/main.go") && reg.masks.contains_key("pkg_b/main.go"));

        let cold_masks = reg.masks;
        for f in &mut inv.files {
            f.cached = true;
        }
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv, 1 << 20);
        rows.clear();
        let reg = resolve(&inv, &mut |r| rows.push(r));
        assert_eq!(reg.masks, cold_masks);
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

        let edited = "package pkg_a\nimport \"net/http\"\nfunc main() { m := http.NewServeMux(); m.HandleFunc(\"/a2\", handlerA); http.ListenAndServe(\":1\", m) }\n";
        inv.files[0].content = edited.as_bytes().to_vec();
        inv.files[0].symbols = crate::symbols::records(
            "local/unit",
            &inv.files[0],
            crate::parse(&inv.files[0]).entities,
        );
        inv.files[0].cached = false;
        inv.files[0].resolution = None;
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv, 1 << 20);
        rows.clear();
        let reg = resolve(&inv, &mut |r| rows.push(r));
        assert!(reg.failures.is_empty());
        assert!(reg.masks.contains_key("pkg_a/main.go") && reg.masks.contains_key("pkg_b/main.go"));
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
        assert_eq!(parse_package_name("\u{feff}package app\n"), Some("app"));
        assert_eq!(
            parse_package_name("\u{feff}// comment\npackage app\n"),
            Some("app")
        );
        assert_eq!(parse_package_name("package 123"), None);
        assert_eq!(parse_package_name("package _"), None);
        assert_eq!(parse_package_name("package"), None);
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
    fn malformed_file_without_route_hint_emits_no_route_diagnostic() {
        let source = "package example\nfunc bad(\n";
        let (reg, rows) = resolve_files(vec![("broken.go", source)]);
        assert!(reg.failures.is_empty());
        assert!(!reg.masks.contains_key("broken.go"));
        assert!(rows.is_empty());
    }

    #[test]
    fn cached_malformed_file_replays_diagnostic_and_mask() {
        use crate::incremental;
        let source = "package example\nimport \"net/http\"\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc reg(m *http.ServeMux) { m.HandleFunc(\"/ok\", h) }\nfunc bad(\n";
        let mut inv = Inventory {
            key: "local/unit".into(),
            full: true,
            files: vec![make_file("broken.go", source)],
            ..Default::default()
        };
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv, 1 << 20);
        let mut rows = Vec::new();
        let reg1 = resolve(&inv, &mut |r| rows.push(r));
        assert_eq!(reg1.failures.len(), 1);
        assert_eq!(reg1.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(reg1.masks["broken.go"], [(0, source.len())]);

        inv.files[0].cached = true;
        incremental::prepare(&inv, Sha256::new()).apply(&mut inv, 1 << 20);
        rows.clear();
        let reg2 = resolve(&inv, &mut |r| rows.push(r));
        assert_eq!(reg1.masks, reg2.masks);
        assert_eq!(reg2.failures.len(), 1);
        assert_eq!(reg2.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(reg2.masks["broken.go"], [(0, source.len())]);
    }

    #[test]
    fn per_file_budget_isolation() {
        let a = make_file(
            "a.go",
            "package p\nimport \"net/http\"\nfunc hA(w http.ResponseWriter, r *http.Request) {}\nfunc regA() { m := http.NewServeMux(); m.HandleFunc(\"/a\", hA); http.ListenAndServe(\":1\", m) }\n",
        );
        let b = make_file(
            "b.go",
            "package p\nimport \"net/http\"\nfunc hB(w http.ResponseWriter, r *http.Request) {}\nfunc regB() { m := http.NewServeMux(); m.HandleFunc(\"/b\", hB); http.ListenAndServe(\":2\", m) }\n",
        );

        // Force a tiny budget that exhausts during the declaration scan.
        let mut out = (0..2).map(|_| GoRoutes::default()).collect::<Vec<_>>();
        resolve_package(&[&a, &b], &mut out, Some(10));
        assert!(out
            .iter()
            .flat_map(|r| &r.failures)
            .any(|d| d.file_path == "a.go" && d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"));
        assert!(out
            .iter()
            .flat_map(|r| &r.failures)
            .any(|d| d.file_path == "b.go" && d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"));
        assert!(out[0].named.is_empty());
        assert!(out[1].named.is_empty());
        // Verify a single file exceeding budget does not poison its sibling when
        // the sibling fits within its own per-file budget.
        let big = make_file(
            "big.go",
            &format!(
                "package p\nimport \"net/http\"\nfunc regBig() {{\n{}\n}}\n",
                "m := http.NewServeMux(); _ = m\n".repeat(400)
            ),
        );

        let mut out2 = (0..2).map(|_| GoRoutes::default()).collect::<Vec<_>>();
        resolve_package(&[&big, &b], &mut out2, Some(2500));
        assert!(out2[0]
            .failures
            .iter()
            .any(|d| d.file_path == "big.go" && d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"));
        assert!(!out2[1].failures.iter().any(|d| d.file_path == "b.go"));
        assert!(out2[0].named.is_empty());
        assert!(out2[1].named.iter().any(|r| r.to_id == "external:route:/b"));
    }

    #[test]
    fn walk_budget_isolated_from_healthy_package_registrations() {
        // The declaration scan is linear. Calls in nested blocks charge for
        // the active scopes, so it is the later expression walk that stops.
        let depth = 150;
        let deep = make_file(
            "deep.go",
            &format!(
                "package p\nimport \"net/http\"\nfunc costly() {{\nhttp.HandleFunc(\"/partial\", health)\n{}{}\n}}",
                "{ http.HandleFunc(\"/deep\", health)\n".repeat(depth),
                "}".repeat(depth)
            ),
        );
        let handler = make_file(
            "handler.go",
            "package p\nimport \"net/http\"\nfunc health(http.ResponseWriter, *http.Request) {}",
        );
        let site = make_file(
            "site.go",
            "package p\nimport \"net/http\"\nfunc reg() { http.HandleFunc(\"/health\", health) }",
        );
        for files in [[&deep, &handler, &site], [&site, &handler, &deep]] {
            let mut out = (0..files.len())
                .map(|_| GoRoutes::default())
                .collect::<Vec<_>>();
            resolve_package(&files, &mut out, Some(5000));
            for (file, routes) in files.iter().zip(out) {
                if file.path == "deep.go" {
                    assert_eq!(routes.failures.len(), 1);
                    let diagnostic = &routes.failures[0];
                    assert_eq!(diagnostic.code, "E_GO_ROUTE_BUDGET_EXCEEDED");
                    assert_eq!(diagnostic.file_path, "deep.go");
                    assert!(diagnostic.detail.contains("walk"), "{diagnostic:?}");
                    assert_eq!(routes.mask, Some(vec![(0, deep.content.len())]));
                    assert!(
                        routes.named.is_empty()
                            && routes.inline.is_empty()
                            && routes.calls.is_empty()
                    );
                } else {
                    assert!(routes.failures.is_empty(), "{:?}", routes.failures);
                    if file.path == "site.go" {
                        assert_eq!(routes.named.len(), 1);
                        assert_eq!(routes.named[0].to_id, "external:route:/health");
                        assert_eq!(routes.calls.len(), 1);
                        assert_eq!(routes.calls[0].to_id, routes.named[0].from_id);
                    }
                }
            }
        }
    }

    #[test]
    fn failed_walk_cannot_publish_shared_router_or_field_paths() {
        let router = make_file(
            "router.go",
            r#"package p
import (
    "net/http"
    "github.com/go-chi/chi/v5"
)
var shared = chi.NewRouter()
var sharedAlias = shared
var separate = chi.NewRouter()
var endpoint = "/old"
type Server struct { API *chi.Mux }
func health(http.ResponseWriter, *http.Request) {}
func register(s *Server) {
    shared.Get("/shared", health)
    s.API.Get("/field", health)
    separate.Get(endpoint, health)
    separate.Get("/safe", health)
    http.ListenAndServe(":1", shared)
}
"#,
        );
        let failed = make_file(
            "rewrite.go",
            &format!(
                r#"package p
import "net/http"
func rewrite(s *Server, path string) {{
    strip := func(next http.Handler) http.Handler {{ return http.StripPrefix("/base", next) }}
    sharedAlias.Use(strip)
    s.API.Use(strip)
    endpoint = path
    // A mention of separate is not an escape of the package router.
    separate := "separate"
    _ = separate
    {}{}{}
}}
"#,
                "{\n".repeat(150),
                "_ = len(path)\n".repeat(80),
                "}\n".repeat(150)
            ),
        );
        let mut out = (0..2).map(|_| GoRoutes::default()).collect::<Vec<_>>();
        resolve_package(&[&router, &failed], &mut out, Some(8000));
        assert_eq!(out[1].failures.len(), 1);
        assert!(
            out[1].failures[0].detail.contains("walk"),
            "{:?}",
            out[1].failures
        );
        let paths: Vec<_> = out[0].named.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(paths, ["external:route:/safe"]);
        assert_eq!(out[0].calls.len(), 1);
    }

    #[test]
    fn package_propagation_budget_failure_masks_every_affected_file() {
        let part = |name: &str, next: &str| {
            let body = format!(
                r#"package p
import "net/http"
func {name}Handler(http.ResponseWriter, *http.Request) {{}}
func {name}(m *http.ServeMux) {{
    m.HandleFunc("/{name}", {name}Handler)
    {next}(m)
}}
"#
            );
            make_file(&format!("{name}.go"), &body)
        };
        let a = part("one", "two");
        let b = part("two", "one");
        // At this limit both walks finish on their own. Their mutual
        // forwarding edges exhaust the remaining steps in propagation.
        let budget = Some(90);
        for file in [&a, &b] {
            let mut single = vec![GoRoutes::default()];
            resolve_package(&[file], &mut single, budget);
            assert!(single[0].failures.is_empty());
            assert_eq!(single[0].named.len(), 1);
        }
        let large = make_file(
            "large.go",
            &format!("package p\nfunc large() {{ {} }}", "_ = 1;".repeat(60)),
        );
        // Exercise both the original propagation and a retry after a
        // declaration failure. The latter also checks nonzero output slots.
        for files in [vec![&a, &b], vec![&large, &b, &a]] {
            let mut out = (0..files.len())
                .map(|_| GoRoutes::default())
                .collect::<Vec<_>>();
            resolve_package(&files, &mut out, budget);
            for (file, routes) in files.iter().zip(out) {
                assert_eq!(routes.failures.len(), 1);
                let diagnostic = &routes.failures[0];
                assert_eq!(diagnostic.code, "E_GO_ROUTE_BUDGET_EXCEEDED");
                assert_eq!(diagnostic.file_path, file.path);
                let phase = if file.path == "large.go" {
                    "declaration scan"
                } else {
                    "package resolution"
                };
                assert!(diagnostic.detail.contains(phase), "{diagnostic:?}");
                assert_eq!(routes.mask, Some(vec![(0, file.content.len())]));
                assert!(
                    routes.named.is_empty() && routes.inline.is_empty() && routes.calls.is_empty()
                );
            }
        }
    }

    #[test]
    fn budget_exhausted_factory_file_emits_no_partial_routes() {
        let factory = make_file(
            "factory.go",
            &format!(
                "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc early(w http.ResponseWriter, r *http.Request) {{}}\nfunc newSub() *chi.Mux {{\n\tr := chi.NewRouter()\n\tr.Get(\"/early\", early)\n{}\n\treturn r\n}}\n",
                "\t_ = 1\n".repeat(500)
            ),
        );
        let main = make_file(
            "main.go",
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc localH(w http.ResponseWriter, r *http.Request) {}\nfunc main() { root := chi.NewRouter(); root.Mount(\"/api\", newSub()); root.Get(\"/local\", localH); http.ListenAndServe(\":8080\", root) }\n",
        );

        let mut out = (0..2).map(|_| GoRoutes::default()).collect::<Vec<_>>();
        resolve_package(&[&factory, &main], &mut out, Some(2500));
        assert!(out
            .iter()
            .flat_map(|r| &r.failures)
            .any(|d| d.file_path == "factory.go" && d.code == "E_GO_ROUTE_BUDGET_EXCEEDED"));
        assert!(!out[1]
            .named
            .iter()
            .any(|r| r.to_id == "external:route:/api/early"));
        assert!(out[1]
            .named
            .iter()
            .any(|r| r.to_id == "external:route:/local"));
    }

    #[test]
    fn factory_diamond_expansion_is_capped() {
        let mut factories = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc leaf(w http.ResponseWriter, r *http.Request) {}\nfunc f16() *chi.Mux { r := chi.NewRouter(); r.Get(\"/end\", leaf); return r }\n",
        );
        for i in (0..16).rev() {
            factories.push_str(&format!(
                "func f{i}() *chi.Mux {{ r := chi.NewRouter(); r.Mount(\"/a\", f{}()); r.Mount(\"/b\", f{}()); r.Mount(\"/c\", f{}()); r.Mount(\"/d\", f{}()); return r }}\n",
                i + 1,
                i + 1,
                i + 1,
                i + 1
            ));
        }
        let main = "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc main() { root := chi.NewRouter(); root.Mount(\"/top\", f0()); http.ListenAndServe(\":8080\", root) }\n";
        let (reg, rows) = resolve_files(vec![("factories.go", &factories), ("main.go", main)]);
        assert_eq!(reg.failures.len(), 1, "{:?}", reg.failures);
        assert_eq!(reg.failures[0].code, "E_GO_ROUTE_BUDGET_EXCEEDED");
        assert_eq!(reg.failures[0].effect_scope, "file");
        assert_eq!(reg.failures[0].file_path, "main.go");
        assert!(
            !rows
                .iter()
                .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id.ends_with("/end")),
            "truncated diamond mount should not emit partial routes"
        );
    }

    #[test]
    fn multi_mount_factory_budget_emits_caller_file_diagnostic() {
        use super::super::mounts::MAX_FACTORY_EDGES;
        // Case 1: Multiple mounts in the same caller file hitting MAX_FACTORY_EXPANSIONS
        // emit one file-scoped E_GO_ROUTE_BUDGET_EXCEEDED diagnostic on that caller.
        let mut factories = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc leaf(w http.ResponseWriter, r *http.Request) {}\nfunc f5() *chi.Mux { r := chi.NewRouter(); r.Get(\"/end\", leaf); return r }\n",
        );
        for i in (0..5).rev() {
            factories.push_str(&format!(
                "func f{i}() *chi.Mux {{ r := chi.NewRouter(); r.Mount(\"/a\", f{}()); r.Mount(\"/b\", f{}()); r.Mount(\"/c\", f{}()); r.Mount(\"/d\", f{}()); return r }}\n",
                i + 1,
                i + 1,
                i + 1,
                i + 1
            ));
        }
        let main_exp = "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc main() { root := chi.NewRouter(); root.Mount(\"/m1\", f0()); root.Mount(\"/m2\", f0()); http.ListenAndServe(\":8080\", root) }\n";
        let (reg_exp, _rows_exp) =
            resolve_files(vec![("factories.go", &factories), ("main.go", main_exp)]);
        assert_eq!(reg_exp.failures.len(), 1, "{:?}", reg_exp.failures);
        assert_eq!(reg_exp.failures[0].code, "E_GO_ROUTE_BUDGET_EXCEEDED");
        assert_eq!(reg_exp.failures[0].effect_scope, "file");
        assert_eq!(reg_exp.failures[0].file_path, "main.go");

        // Case 2: Oversized mount exceeding MAX_FACTORY_EDGES does not consume total_emitted
        // for a smaller sibling mount, and reports the diagnostic on the caller file.
        let mut big = String::from(
            "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc small() *chi.Mux { r := chi.NewRouter(); r.Get(\"/ok\", h); return r }\nfunc big() *chi.Mux {\n\tr := chi.NewRouter()\n",
        );
        for i in 0..=MAX_FACTORY_EDGES {
            big.push_str(&format!("\tr.Get(\"/r{i}\", h)\n"));
        }
        big.push_str("\treturn r\n}\n");
        let main_edge = "package p\nimport (\n\t\"net/http\"\n\t\"github.com/go-chi/chi/v5\"\n)\nfunc main() { root := chi.NewRouter(); root.Mount(\"/big\", big()); root.Mount(\"/small\", small()); http.ListenAndServe(\":8080\", root) }\n";
        let (reg_edge, rows_edge) =
            resolve_files(vec![("factories.go", &big), ("main.go", main_edge)]);
        assert_eq!(reg_edge.failures.len(), 1, "{:?}", reg_edge.failures);
        assert_eq!(reg_edge.failures[0].code, "E_GO_ROUTE_BUDGET_EXCEEDED");
        assert_eq!(reg_edge.failures[0].effect_scope, "file");
        assert_eq!(reg_edge.failures[0].file_path, "main.go");
        assert!(rows_edge
            .iter()
            .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id == "external:route:/small/ok"));
        assert!(!rows_edge
            .iter()
            .any(|r| r.kind == "HANDLES_ROUTE" && r.to_id.starts_with("external:route:/big/")));
    }

    #[test]
    fn bom_prefixed_file_shares_package_router() {
        let router =
            "\u{feff}package app\nimport \"github.com/gin-gonic/gin\"\nvar r = gin.New()\n";
        let routes = "package app\nimport \"github.com/gin-gonic/gin\"\nfunc h(c *gin.Context) {}\nfunc main() { r.GET(\"/x\", h) }\n";
        let (_reg, rows) = resolve_files(vec![("router.go", router), ("routes.go", routes)]);
        assert!(
            rows.iter().any(|r| r.kind == "HANDLES_ROUTE"
                && r.from_id.ends_with(":h")
                && r.to_id == "external:route:/x"),
            "expected BOM-prefixed router.go to share package router r (rows: {rows:?})"
        );
    }
}
