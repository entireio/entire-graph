use super::*;

#[derive(Default)]
pub(super) struct GroupedUse;

impl Repair for GroupedUse {
    fn collect(node: Node, src: &[u8], _: u32, patches: &mut Vec<Patch>) -> bool {
        if node.ty() != b"namespace_use_group" {
            return true;
        }
        if let Some(at) = php_group_comma(node, src) {
            patches.push((node, at, b' '));
        }
        false
    }

    fn accepts(&mut self, token: Node, id: Node, parent: Node) -> bool {
        id.end() == token.end()
            && id.ty() == b"namespace_use_group"
            && parent.ty() == b"namespace_use_declaration"
    }
}
