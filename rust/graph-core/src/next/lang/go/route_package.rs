//! Group and parse Go files by directory and package clause. Each file
//! retains its own source, imports, call-site coordinates and masks.
use super::*;
use std::collections::BTreeMap;

fn package_key(f: &File) -> (&str, &str) {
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
            .entry(package_key(f))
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
        let mut results: Vec<_> = files.iter().map(|_| GoRoutes::default()).collect();
        resolve_package(&files, &mut results);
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

pub(super) struct Source<'a> {
    pub slot: usize,
    pub file: &'a File,
    pub src: &'a str,
    pub imports: HashMap<&'a str, &'static str>,
    // Distinguish equal byte offsets in siblings without changing source spans.
    pub base: usize,
    tree: Tree,
}

impl Source<'_> {
    pub fn root(&self) -> Node {
        unsafe { ts_tree_root_node(self.tree.0) }
    }
}

fn resolve_package(files: &[&File], out: &mut [GoRoutes]) {
    let mut sources = Vec::new();
    let mut base = 0;
    let mut parser = Parser::new(unsafe { tree_sitter_go() });
    for (slot, &file) in files.iter().enumerate() {
        let Ok(src) = std::str::from_utf8(&file.content) else {
            continue;
        };

        let Some(mut tree) = parser.parse(&file.content) else {
            // A timed-out parser must not continue the unfinished input on its next call.
            parser = Parser::new(unsafe { tree_sitter_go() });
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
        let root = unsafe { ts_tree_root_node(tree.0) };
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
