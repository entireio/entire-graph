use super::*;

// A syntax quote contains executable islands. Each unquote cancels one
// level of quoting. Leave those islands for the ordinary traversal.
pub(super) fn syntax_quote(node: Node, ranges: &mut Vec<Range<usize>>, todo: &mut Vec<Node>) {
    let mut stack = vec![(node, 0usize)];
    let mut start = node.start();
    while let Some((n, depth)) = stack.pop() {
        let depth = match n.ty() {
            b"syn_quoting_lit" => depth + 1,
            b"unquoting_lit" | b"unquote_splicing_lit" => depth - 1,
            b"dis_expr" => continue,
            _ => depth,
        };
        if depth == 0 {
            ranges.push(start..n.start());
            start = n.end();
            todo.push(n);
        } else {
            stack.extend(n.children().into_iter().rev().map(|child| (child, depth)));
        }
    }
    ranges.push(start..node.end());
}
