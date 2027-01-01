use super::*;

// PHP permits one trailing comma in a grouped use. The grammar can
// report it as an ERROR containing just the comma, or insert a missing
// clause after the separator. Only patch a real comma following a valid
// member and immediately preceding the closing brace (apart from comments).
pub(super) fn php_group_comma(group: Node, src: &[u8]) -> Option<usize> {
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
