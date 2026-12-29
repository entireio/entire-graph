// Retry only errors with a known grammar gap. Accept the replacement tree
// only if it is clean and every changed byte binds to the expected node.
use super::*;

extern "C" {
    fn ts_node_named_descendant_for_byte_range(n: Node, start: u32, end: u32) -> Node;
    fn ts_node_parent(n: Node) -> Node;
}

#[path = "../lang/dart/repairs.rs"]
mod dart;
#[path = "../lang/data/repairs.rs"]
mod data;
#[path = "../lang/scientific/repairs.rs"]
mod julia;
#[path = "../lang/jvm/repairs.rs"]
mod jvm;
#[path = "../lang/php/repairs.rs"]
mod php;
#[path = "../lang/python/repairs.rs"]
mod python;

pub(super) fn recover(parser: &mut Parser, tree: Tree, src: &[u8], lang: Language) -> Tree {
    let root = unsafe { ts_tree_root_node(tree.0) };
    if !root.has_error() {
        return tree;
    }
    match lang {
        Language::Julia => masked(parser, tree, src, root, julia::mask),
        Language::Kotlin => masked(parser, tree, src, root, jvm::mask),
        Language::Dart => masked(parser, tree, src, root, dart::mask),
        Language::Php => patched::<php::GroupedUse>(parser, tree, src, root),
        Language::Python => patched::<python::TemplateStrings>(parser, tree, src, root),
        Language::Sql => patched::<data::SqlAlias>(parser, tree, src, root),
        _ => tree,
    }
}

fn masked(
    parser: &mut Parser,
    tree: Tree,
    src: &[u8],
    root: Node,
    mask: fn(Node, &[u8], &mut [u8]),
) -> Tree {
    let mut text = src.to_vec();
    mask(root, src, &mut text);
    (text != src)
        .then(|| parser.parse(&text))
        .flatten()
        .filter(|t| !unsafe { ts_tree_root_node(t.0) }.has_error())
        .unwrap_or(tree)
}

// Keep the original token to validate its replacement against the new tree.
type Patch = (Node, usize, u8);

trait Repair: Default {
    /// Return true to visit children of this node.
    fn collect(node: Node, src: &[u8], depth: u32, patches: &mut Vec<Patch>) -> bool;
    fn prepare(&mut self, _patches: &[Patch]) {}
    fn accepts(&mut self, token: Node, replacement: Node, parent: Node) -> bool;
}

fn patched<R: Repair>(parser: &mut Parser, tree: Tree, src: &[u8], root: Node) -> Tree {
    let mut pending = vec![(root, 0)];
    let mut patches = Vec::new();
    while let Some((node, depth)) = pending.pop() {
        if depth < LIMIT && node.has_error() && R::collect(node, src, depth, &mut patches) {
            pending.extend(node.all_children().into_iter().map(|n| (n, depth + 1)));
        }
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
    let mut rule = R::default();
    rule.prepare(&patches);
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
        if !rule.accepts(token, id, parent) {
            return tree;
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
