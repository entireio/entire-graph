use super::*;

use std::collections::HashSet;

#[derive(Default)]
pub(super) struct TemplateStrings {
    starts: HashSet<usize>,
    groups: HashSet<usize>,
}

impl Repair for TemplateStrings {
    fn collect(node: Node, src: &[u8], _: u32, patches: &mut Vec<Patch>) -> bool {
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
                return false;
            }
        }

        true
    }

    fn prepare(&mut self, patches: &[Patch]) {
        self.starts.extend(patches.iter().map(|p| p.0.start()));
    }

    fn accepts(&mut self, _: Node, id: Node, parent: Node) -> bool {
        if id.ty() != b"string_start" || parent.ty() != b"string" {
            return false;
        }
        let group = unsafe { ts_node_parent(parent) };
        if !group.id.is_null()
            && group.ty() == b"concatenated_string"
            && self.groups.insert(group.start())
            && group
                .children()
                .iter()
                .any(|n| n.ty() == b"string" && !self.starts.contains(&n.start()))
        {
            return false;
        }

        true
    }
}
