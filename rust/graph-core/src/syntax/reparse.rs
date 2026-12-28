// Retry only errors with a known grammar gap. Accept the replacement tree
// only if it is clean and every changed byte binds to the expected node.
use super::*;
use std::collections::HashSet;

extern "C" {
    fn ts_node_prev_sibling(n: Node) -> Node;
    fn ts_node_named_descendant_for_byte_range(n: Node, start: u32, end: u32) -> Node;
    fn ts_node_parent(n: Node) -> Node;
}
fn qualify(node: Node) -> Option<Node> {
    if !matches!(node.ty(), b"qualify" | b"ERROR") {
        return None;
    }
    let token = *node.all_children().first()?;
    (token.ty() == b"keyword_qualify"
        && !unsafe { ts_node_is_missing(token) }
        && (node.ty() != b"ERROR" || (token.start() == node.start() && token.end() == node.end())))
    .then_some(token)
}
// PHP permits one trailing comma in a grouped use. The grammar can
// report it as an ERROR containing just the comma, or insert a missing
// clause after the separator. Only patch a real comma following a valid
// member and immediately preceding the closing brace (apart from comments).
fn php_group_comma(group: Node, src: &[u8]) -> Option<usize> {
    let mut members = group
        .all_children()
        .into_iter()
        .rev()
        .filter(|n| n.ty() != b"comment");
    let close = members.next()?;
    if close.ty() != b"}" || unsafe { ts_node_is_missing(close) } {
        return None;
    }
    let mut comma = members.next()?;
    if comma.ty() == b"namespace_use_group_clause"
        && comma.has_error()
        && comma.start() == comma.end()
    {
        comma = members.next()?;
    }
    let prev = members.next()?;
    (matches!(comma.ty(), b"," | b"ERROR")
        && comma.text(src) == b","
        && prev.ty() == b"namespace_use_group_clause"
        && !prev.has_error())
    .then_some(comma.start())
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
            separate_kotlin_members(root, &mut masked);
        } else {
            mask::dart_patterns(&mut masked);
        }
        if masked != src {
            if let Some(next) = parser.parse(&masked) {
                if !unsafe { ts_tree_root_node(next.0) }.has_error() {
                    return next;
                }
            }
        }
        // A one-line nested class can swallow the outer declaration into
        // ERROR. Accept a retry only when a separator ends a nested class.
        // Semicolons preserve both byte offsets and source line numbers.
        if lang == Language::Kotlin
            && kotlin_members::separate_closing_braces(root, &mut masked, b';')
        {
            // Separating the braces may expose a previously missing
            // class_body whose last member also needs a separator.
            for pass in 0..2 {
                let Some(next) = parser.parse(&masked) else {
                    break;
                };
                let retry = unsafe { ts_tree_root_node(next.0) };
                if !retry.has_error() {
                    if recovered_nested_class(retry, src, &masked) {
                        return next;
                    }
                    break;
                }
                if pass != 0 || !separate_kotlin_members(retry, &mut masked) {
                    break;
                }
            }
        }
        return tree;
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

fn separate_kotlin_members(root: Node, masked: &mut [u8]) -> bool {
    let mut changed = false;
    for at in kotlin_member_ends(root, masked) {
        if matches!(masked.get(at), Some(b' ' | b'\t')) {
            masked[at] = b';';
            changed = true;
        }
    }
    changed
}

fn recovered_nested_class(root: Node, src: &[u8], masked: &[u8]) -> bool {
    let mut pending = vec![(root, 0)];
    while let Some((n, depth)) = pending.pop() {
        if depth >= LIMIT {
            continue;
        }
        for child in n.children() {
            if matches!(n.ty(), b"class_body" | b"enum_class_body")
                && child.ty() == b"class_declaration"
                && src.get(child.end()) != masked.get(child.end())
            {
                return true;
            }
            pending.push((child, depth + 1));
        }
    }
    false
}

// Kotlin expects a hidden separator after a final member on the same
// line as the class brace. Validate just those insertions, never extracting
// symbols from the shifted copy.
fn kotlin_member_ends(root: Node, src: &[u8]) -> Vec<usize> {
    let mut pending = vec![(root, 0)];
    let mut offsets = Vec::new();
    while let Some((n, depth)) = pending.pop() {
        if depth >= LIMIT || !n.has_error() {
            continue;
        }
        pending.extend(n.children().into_iter().map(|c| (c, depth + 1)));
        if n.ty() == b"class_body" {
            let children = n.all_children();
            if let Some((close, before)) = children.split_last() {
                let Some(member) = before.iter().rev().find(|m| m.ty() != b"multiline_comment")
                else {
                    continue;
                };
                let member = if member.ty() == b"ERROR" {
                    let members = member.children();
                    if members.len() != 1 {
                        continue;
                    }
                    members[0]
                } else {
                    *member
                };
                if close.ty() == b"}"
                    && !unsafe { ts_node_is_missing(*close) }
                    && matches!(
                        member.ty(),
                        b"function_declaration"
                            | b"property_declaration"
                            | b"companion_object"
                            | b"class_declaration"
                    )
                    && !member.has_error()
                    && !src[member.end()..close.start()].contains(&b'\n')
                {
                    offsets.push(member.end());
                }
            }
        }
    }
    offsets
}

pub(super) fn kotlin_member_separators(parser: &mut Parser, root: Node, src: &[u8]) -> bool {
    let mut offsets = kotlin_member_ends(root, src);
    if offsets.is_empty() {
        return false;
    }
    offsets.sort_unstable();
    let mut patched = Vec::with_capacity(src.len() + offsets.len());
    let mut last = 0;
    for at in offsets {
        patched.extend_from_slice(&src[last..at]);
        patched.push(b';');
        last = at;
    }
    patched.extend_from_slice(&src[last..]);
    parser
        .parse(&patched)
        .is_some_and(|tree| !unsafe { ts_tree_root_node(tree.0) }.has_error())
}
