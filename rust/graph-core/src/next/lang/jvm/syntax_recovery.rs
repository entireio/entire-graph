use super::*;

// Kotlin expects a hidden separator after a final member on the same
// line as the class brace. Validate just those insertions, never extracting
// symbols from the shifted copy.
pub(super) fn kotlin_member_ends(root: Node, src: &[u8]) -> Vec<usize> {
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
                        b"function_declaration" | b"property_declaration" | b"companion_object"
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

pub(in super::super) fn kotlin_member_separators(
    parser: &mut Parser,
    root: Node,
    src: &[u8],
) -> bool {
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
