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
pub(super) fn recover(parser: &mut Parser, tree: Tree, src: &[u8], lang: Language) -> Tree {
    let root = unsafe { ts_tree_root_node(tree.0) };
    if !matches!(lang, Language::Python | Language::Sql) || !root.has_error() {
        return tree;
    }
    let mut pending = vec![(root, 0)];
    let mut patches = Vec::new();
    while let Some((node, depth)) = pending.pop() {
        if depth >= LIMIT || !node.has_error() {
            continue;
        }
        if lang == Language::Python {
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
        if lang == Language::Sql {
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
