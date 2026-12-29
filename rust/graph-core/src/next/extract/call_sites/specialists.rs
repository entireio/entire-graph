//! Direct application heads from the original tree. The Haskell and OCaml
//! scanners shrink comments and strings, so offsets into their input cannot
//! be mapped to the source. Keep the written qualifier until resolution.
use super::*;
use std::collections::HashMap;

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Index(HashMap<Vec<u8>, Vec<usize>>);

impl Index {
    pub(crate) fn offsets(&self, spelling: &str, range: Range<usize>) -> &[usize] {
        let Some(all) = self.0.get(spelling.as_bytes()) else {
            return &[];
        };
        &all[all.partition_point(|&i| i < range.start)..all.partition_point(|&i| i < range.end)]
    }

    pub(super) fn insert(&mut self, spelling: &[u8], name: Node) {
        if let Some(offsets) = self.0.get_mut(spelling) {
            offsets.push(name.start());
        } else {
            self.0.insert(spelling.to_vec(), vec![name.start()]);
        }
    }
}

// A visitor can change the scope inherited by descendants, or schedule
// selected children itself and return false to skip the default traversal.
pub(super) fn walk(
    root: Node,
    mut visit: impl FnMut(Node, &mut usize, &mut Vec<(Node, usize)>) -> bool,
) {
    let mut stack = vec![(root, 0)];
    while let Some((node, mut scope_end)) = stack.pop() {
        let kind = node.ty();
        if kind == b"ERROR" || kind.ends_with(b"comment") || kind.ends_with(b"string_literal") {
            continue;
        }
        if visit(node, &mut scope_end, &mut stack) {
            stack.extend(node.children().into_iter().rev().map(|n| (n, scope_end)));
        }
    }
}
