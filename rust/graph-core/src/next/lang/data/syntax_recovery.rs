use super::*;

pub(super) fn qualify(node: Node) -> Option<Node> {
    if !matches!(node.ty(), b"qualify" | b"ERROR") {
        return None;
    }
    let token = *node.all_children().first()?;
    (token.ty() == b"keyword_qualify"
        && !unsafe { ts_node_is_missing(token) }
        && (node.ty() != b"ERROR" || (token.start() == node.start() && token.end() == node.end())))
    .then_some(token)
}
