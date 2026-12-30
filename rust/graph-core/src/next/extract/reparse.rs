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
        Language::Kotlin => jvm::recover(parser, tree, src, root),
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

pub(super) struct DeclarationRetry {
    // Own the nodes borrowed by declarations through metadata extraction.
    _tree: Tree,
    pub declarations: Declarations,
    pub added: Vec<bool>,
}

// Python expands tabs to the next multiple of eight, even in mixed indentation.
fn indentation(prefix: &[u8]) -> usize {
    prefix.iter().fold(0, |column, byte| match byte {
        b'\t' => (column / 8 + 1) * 8,
        12 => 0,
        _ => column + 1,
    })
}

fn line_prefix(node: Node, src: &[u8]) -> &[u8] {
    let column = unsafe { ts_node_start_point(node).column } as usize;
    &src[node.start() - column..node.start()]
}

// Rust can wrap the entire file in ERROR, including complete items before
// the damaged one. Start at the first unparsed child so those items survive.
fn rust_error_start(node: Node, children: &[Node]) -> Node {
    let mut prefix = 0;
    for (i, child) in children.iter().enumerate() {
        if child.has_error() {
            break;
        }
        match child.ty() {
            // Outer attributes belong with the following item, even if broken.
            b"attribute_item" | b"line_comment" | b"block_comment" => continue,
            b"use_declaration" | b"macro_definition" => prefix = i + 1,
            ty if ty.ends_with(b"_item") => prefix = i + 1,
            _ => break,
        }
    }
    children.get(prefix).copied().unwrap_or(node)
}

fn starter(node: Node, src: &[u8], lang: Language) -> bool {
    let text = node.text(src);
    match lang {
        Language::Python => {
            matches!(
                node.ty(),
                b"identifier" | b"def" | b"class" | b"async" | b"@"
            ) && matches!(text, b"def" | b"class" | b"async" | b"@")
        }
        Language::Rust => {
            (node.ty() == b"identifier" || node.ty() == text)
                && matches!(
                    text,
                    b"fn"
                        | b"struct"
                        | b"enum"
                        | b"trait"
                        | b"impl"
                        | b"pub"
                        | b"async"
                        | b"unsafe"
                        | b"const"
                        | b"extern"
                        | b"mod"
                        | b"#"
                )
        }
        _ => false,
    }
}

// The grammar can lex a keyword as an identifier inside ERROR. Use only
// complete leaves, never text within a string, comment or larger identifier.
fn declaration_gap(root: Node, src: &[u8], lang: Language) -> Option<std::ops::Range<usize>> {
    let mut pending = vec![(root, 0, None)];
    while let Some((node, depth, mut error)) = pending.pop() {
        if depth >= LIMIT || matches!(node.ty(), b"string" | b"comment" | b"concatenated_string") {
            continue;
        }
        if lang == Language::Rust
            && matches!(
                node.ty(),
                b"string_literal"
                    | b"raw_string_literal"
                    | b"char_literal"
                    | b"line_comment"
                    | b"block_comment"
                    | b"token_tree"
                    | b"macro_definition"
            )
        {
            continue;
        }
        if error.is_none() && !node.has_error() {
            continue;
        }
        let children = node.all_children();
        if error.is_none() && node.ty() == b"ERROR" {
            let start = if lang == Language::Rust {
                rust_error_start(node, &children)
            } else {
                node
            };
            let line = line_prefix(start, src);
            let width = line
                .iter()
                .take_while(|&&b| matches!(b, b' ' | b'\t' | 12))
                .count();
            error = Some((start.start(), indentation(&line[..width])));
        }
        if children.is_empty() {
            let Some((start, indent)) = error else {
                continue;
            };
            if node.start() <= start || !starter(node, src, lang) {
                continue;
            }
            let prefix = line_prefix(node, src);
            if !prefix.iter().rev().all(|b| matches!(b, b' ' | b'\t' | 12)) {
                continue;
            }
            if indentation(prefix) <= indent {
                return Some(start..node.start());
            }
        }
        pending.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, depth + 1, error)),
        );
    }
    None
}

// Declarations are emitted in source order. Match the old rows as
// a subsequence, including the source position to distinguish repeated names.
fn additions(before: &Declarations, after: &Declarations) -> Option<Vec<bool>> {
    if after.exceeded || before.exceeded || after.rows.len() <= before.rows.len() {
        return None;
    }
    let mut old = 0;
    let mut added = Vec::with_capacity(after.rows.len());
    for (i, row) in after.rows.iter().enumerate() {
        let same = before.rows.get(old).is_some_and(|prev| {
            row.node.start() == prev.node.start()
                && row.node.end() == prev.node.end()
                && row.kind == prev.kind
                && row.flags == prev.flags
                && after.scope(Some(i)) == before.scope(Some(old))
        });
        added.push(!same);
        old += usize::from(same);
    }
    (old == before.rows.len()).then_some(added)
}

pub(super) fn declarations(
    parser: &mut Parser,
    root: Node,
    src: &[u8],
    input: &[u8],
    lang: Language,
    retry_micros: u64,
    walk: impl Fn(Node, &[u8]) -> Declarations,
) -> Result<Option<DeclarationRetry>, ()> {
    let Some(gap) = declaration_gap(root, input, lang) else {
        return Ok(None);
    };
    // Only report exhaustion if there was a declaration to retry.
    // Passing zero to tree-sitter would disable its timeout.
    if retry_micros == 0 {
        return Err(());
    }
    let mut masked = input.to_vec();
    for byte in &mut masked[gap] {
        if !matches!(*byte, b'\r' | b'\n' | b'\t' | 12) {
            *byte = b' ';
        }
    }
    unsafe { ts_parser_set_timeout_micros(parser.0, retry_micros) };
    let tree = parser.parse(&masked).ok_or(())?;
    let next = unsafe { ts_tree_root_node(tree.0) };
    // A second broken declaration can look like a newly recovered symbol.
    if next.has_error() {
        return Ok(None);
    }
    let before = walk(root, src);
    let declarations = walk(next, src);
    Ok(
        additions(&before, &declarations).map(|added| DeclarationRetry {
            _tree: tree,
            declarations,
            added,
        }),
    )
}
