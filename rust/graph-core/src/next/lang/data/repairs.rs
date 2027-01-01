use super::*;

extern "C" {
    fn ts_node_prev_sibling(n: Node) -> Node;
}

#[derive(Default)]
pub(super) struct SqlAlias;

impl Repair for SqlAlias {
    fn collect(node: Node, _: &[u8], depth: u32, patches: &mut Vec<Patch>) -> bool {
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

        true
    }

    fn accepts(&mut self, token: Node, id: Node, parent: Node) -> bool {
        id.end() == token.end()
            && parent.ty() == b"relation"
            && parent
                .field(b"alias")
                .is_some_and(|alias| alias.id == id.id)
    }
}
