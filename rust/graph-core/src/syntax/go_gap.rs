//! The pinned grammar treats the Go builtin new as accepting a type only.
//! Go 1.26 also accepts an expression. Re-parse such calls using an ordinary
//! identifier as callee. Keep the original declarations and use original
//! source text for value references. Leave other syntax errors untouched.
//!
//! The diagnostic strings are part of the production snapshot contract. This
//! narrow compatibility check does not implement a general go/parser oracle.
use super::*;
use regex::bytes::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

pub(super) fn retry_new_expression(src: &[u8]) -> Option<Tree> {
    static NEW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bnew\s*\(").unwrap());
    if !NEW.is_match(src) {
        return None;
    }
    let mut rewritten = src.to_vec();
    for m in NEW.find_iter(src) {
        rewritten[m.start()..m.start() + 3].copy_from_slice(b"n_e");
    }
    let mut parser = Parser::new(unsafe { tree_sitter_go() });
    let tree = parser.parse(&rewritten)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() || !root.children().iter().any(|n| n.ty() == b"package_clause") {
        return None;
    }
    Some(tree)
}

pub(super) fn check(src: &[u8], recovered: &Declarations) -> Option<Vec<String>> {
    let tree = retry_new_expression(src)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let checked = visit(
        root,
        src,
        Language::Go as u32,
        false,
        LIMIT,
        &AtomicU32::new(0),
    );
    if checked.exceeded {
        return None;
    }
    let mut counts = HashMap::<_, usize>::new();
    for row in &recovered.rows {
        let name = &recovered.names[row.name..row.name + row.len];
        *counts.entry((row.kind as usize, name)).or_default() += 1;
    }
    let mut lost = Vec::new();
    for row in &checked.rows {
        if !matches!(row.kind, Kind::Function | Kind::Method | Kind::Type) {
            continue;
        }
        let name = &checked.names[row.name..row.name + row.len];
        match counts.get_mut(&(row.kind as usize, name)) {
            Some(remaining) if *remaining > 0 => *remaining -= 1,
            _ => lost.push(String::from_utf8_lossy(name).into_owned()),
        }
    }
    Some(lost)
}

pub(super) fn detail(lost: &[String]) -> String {
    let mut suffix = "; go/parser accepts the file".to_owned();
    if !lost.is_empty() {
        suffix.push_str(", but the bundled tree-sitter Go grammar recovered no symbol for ");
        suffix.push_str(&lost[..lost.len().min(5)].join(", "));
        if lost.len() > 5 {
            suffix.push_str(&format!(" and {} more", lost.len() - 5))
        }
    }
    suffix
}
