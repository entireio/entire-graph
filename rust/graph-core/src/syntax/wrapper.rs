// A wrapper changes the displayed span and body hash, while callers,
// ordering and rename detection still refer to the declaration inside it.
use super::*;

extern "C" {
    pub(super) fn ts_node_parent(n: Node) -> Node;
}

fn owns(outer: Node, inner: Node, src: &[u8]) -> bool {
    let mut pos = outer.start();
    let clear = |a, b| {
        src.get(a..b)
            .is_some_and(|s| !s.iter().any(|c| b";{}".contains(c)))
    };
    for child in outer.children() {
        if child.start() >= inner.start() {
            break;
        }
        if matches!(
            child.ty(),
            b"template_parameter_list" | b"requires_clause" | b"comment"
        ) {
            if !clear(pos, child.start()) {
                return false;
            }
            pos = child.end();
        }
    }
    clear(pos, inner.start())
}

pub(super) fn extend(e: &mut Entity, mut node: Node, src: &[u8]) {
    loop {
        let parent = unsafe { ts_node_parent(node) };
        if parent.id.is_null() {
            break;
        }
        match parent.ty() {
            b"decorated_definition" => {
                node = parent;
                break;
            }
            b"template_declaration" if owns(parent, node, src) => node = parent,
            _ => break,
        }
    }
    let start = node.start();
    if start >= e.source_start_byte || e.source_end_byte > src.len() {
        return;
    }
    e.declaration_line = e.start_line;
    e.start_line = unsafe { ts_node_start_point(node).row as usize + 1 };
    e.body_hash = hash(&normalize(&String::from_utf8_lossy(
        &src[start..e.source_end_byte],
    )));
    let prefix = normalize(&String::from_utf8_lossy(&src[start..e.source_start_byte]));
    e.fingerprint = hash(&format!("{prefix}\0{}", e.fingerprint));
}
