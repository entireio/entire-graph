// Retry only errors with a known grammar gap. Accept the replacement tree
// only if it is clean and every changed byte binds to the expected node.
use super::*;
use std::collections::HashSet;

extern "C" {
    fn ts_node_prev_sibling(n: Node) -> Node;
    fn ts_node_named_descendant_for_byte_range(n: Node, start: u32, end: u32) -> Node;
    fn ts_node_parent(n: Node) -> Node;
}

pub(super) fn recover(parser: &mut Parser, tree: Tree, src: &[u8], lang: Language) -> Tree {
    let root = unsafe { ts_tree_root_node(tree.0) };
    if !root.has_error() {
        return tree;
    }
    if matches!(lang, Language::Kotlin | Language::Dart) {
        let mut masked = src.to_vec();
        if lang == Language::Kotlin {
            // Reuse only existing whitespace at a verified member end.
            // Offsets must continue to refer to the original source.
            // Older grammars can wrap an entire one-line companion in
            // ERROR, leaving no class_body nodes to inspect. In that
            // case the inner member and companion each need a separator.
            let code = crate::c::strip(src);
            static COMPANION: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(
                || {
                    regex::bytes::Regex::new(
                r"\bcompanion[ \t]+object[ \t]*(?:\w+[ \t]*)?\{[ \t]*(?:fun|val|var)\b[^{}\n]+?([ \t])\}[ \t]*([ \t])\}"
            ).unwrap()
                },
            );
            for cap in COMPANION.captures_iter(&code) {
                for i in [1, 2] {
                    let at = cap.get(i).unwrap().start();
                    if src[at].is_ascii_whitespace() {
                        masked[at] = b';';
                    }
                }
            }
            for at in kotlin_member_ends(root, src) {
                if matches!(src.get(at), Some(b' ' | b'\t')) {
                    masked[at] = b';';
                }
            }
        } else {
            mask::dart_patterns(&mut masked);
        }
        return (masked != src)
            .then(|| parser.parse(&masked))
            .flatten()
            .filter(|t| !unsafe { ts_tree_root_node(t.0) }.has_error())
            .unwrap_or(tree);
    }
    if !matches!(lang, Language::Python | Language::Sql | Language::Php) {
        return tree;
    }
    let mut pending = vec![(root, 0)];
    let mut patches = Vec::new();
    while let Some((node, depth)) = pending.pop() {
        if depth >= LIMIT || !node.has_error() {
            continue;
        }
        if lang == Language::Php {
            if node.ty() == b"namespace_use_group" {
                if let Some(at) = php_group_comma(node, src) {
                    patches.push((node, at, b' '));
                }
                continue;
            }
        } else if lang == Language::Python {
            if node.ty() == b"ERROR"
                && matches!(src.get(node.end()), Some(34 | 39))
                && node.end() - node.start() <= 2
            {
                let at = match node.text(src).to_ascii_lowercase().as_slice() {
                    b"t" | b"tr" => Some(0),
                    b"rt" => Some(1),
                    _ => None,
                };
                if let Some(at) = at {
                    patches.push((node, node.start() + at, b'f'));
                    continue;
                }
            }
        } else {
            if let Some(tok) = qualify(node) {
                patches.push((tok, tok.start(), b'_'))
            }
            if node.ty() == b"ERROR" {
                let mut prev = unsafe { ts_node_prev_sibling(node) };
                for _ in depth..LIMIT {
                    if prev.id.is_null() || prev.has_error() {
                        break;
                    }
                    if let Some(tok) = qualify(prev) {
                        patches.push((tok, tok.start(), b'_'));
                        break;
                    }
                    let Some(&last) = prev.all_children().last() else {
                        break;
                    };
                    prev = last;
                }
            }
        }
        pending.extend(node.all_children().into_iter().map(|n| (n, depth + 1)));
    }
    if patches.is_empty() {
        return tree;
    }
    let mut masked = src.to_vec();
    for &(_, at, b) in &patches {
        masked[at] = b
    }
    let Some(next) = parser.parse(&masked) else {
        return tree;
    };
    let root = unsafe { ts_tree_root_node(next.0) };
    if root.has_error() {
        return tree;
    }
    let mut groups = HashSet::new();
    let starts: HashSet<_> = patches.iter().map(|p| p.0.start()).collect();
    for (token, _, _) in patches {
        let id = unsafe {
            ts_node_named_descendant_for_byte_range(root, token.start() as u32, token.end() as u32)
        };
        if id.id.is_null() || id.start() != token.start() {
            return tree;
        }
        let parent = unsafe { ts_node_parent(id) };
        if parent.id.is_null() {
            return tree;
        }
        if lang == Language::Php {
            if id.end() != token.end()
                || id.ty() != b"namespace_use_group"
                || parent.ty() != b"namespace_use_declaration"
            {
                return tree;
            }
        } else if lang == Language::Sql {
            if id.end() != token.end()
                || parent.ty() != b"relation"
                || !parent.field(b"alias").is_some_and(|n| n.id == id.id)
            {
                return tree;
            }
        } else {
            if id.ty() != b"string_start" || parent.ty() != b"string" {
                return tree;
            }
            let group = unsafe { ts_node_parent(parent) };
            if !group.id.is_null()
                && group.ty() == b"concatenated_string"
                && groups.insert(group.start())
                && group
                    .children()
                    .iter()
                    .any(|n| n.ty() == b"string" && !starts.contains(&n.start()))
            {
                return tree;
            }
        }
    }
    next
}

#[path = "../lang/data/syntax_recovery.rs"]
mod data_syntax_recovery;
use self::data_syntax_recovery::qualify;

#[path = "../lang/php/syntax_recovery.rs"]
mod php_syntax_recovery;
use self::php_syntax_recovery::php_group_comma;

#[path = "../lang/jvm/syntax_recovery.rs"]
mod jvm_syntax_recovery;
use self::jvm_syntax_recovery::kotlin_member_ends;
pub(super) use self::jvm_syntax_recovery::kotlin_member_separators;
