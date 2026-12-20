//! HCL declarations. Nested attributes belong to their block. Top-level
//! attributes also occur without any blocks in Terraform variable files.
use super::*;

pub(super) fn walk(root: Node, src: &[u8]) -> Declarations {
    let mut out = Declarations::default();
    let mut stack = vec![(root, 0, false)];
    while let Some((node, depth, top)) = stack.pop() {
        if depth >= LIMIT {
            out.exceeded = true;
            continue;
        }
        let children = node.children();
        match node.ty() {
            b"block" => {
                let mut name = Vec::new();
                for child in &children {
                    let part = match child.ty() {
                        b"identifier" => trim(child.text(src)),
                        b"string_lit" => child
                            .children()
                            .into_iter()
                            .find(|c| c.ty() == b"template_literal")
                            .map(|c| trim(c.text(src)))
                            .unwrap_or_else(|| {
                                let mut text = trim(child.text(src));
                                while let Some(rest) = text.strip_prefix(b"\"") {
                                    text = rest;
                                }
                                while let Some(rest) = text.strip_suffix(b"\"") {
                                    text = rest;
                                }
                                text
                            }),
                        _ => continue,
                    };
                    if !part.is_empty() {
                        if !name.is_empty() {
                            name.push(b'.');
                        }
                        name.extend_from_slice(part);
                    }
                }
                if !name.is_empty() {
                    out.emit(node, Kind::Block, None, &name, 0);
                }
            }
            b"attribute" if top => {
                if let Some(id) = children.iter().find(|c| c.ty() == b"identifier") {
                    let name = trim(id.text(src));
                    if !name.is_empty() {
                        out.emit(node, Kind::Setting, None, name, 0);
                    }
                }
            }
            _ => {}
        }
        let top_body = depth == 1 && node.ty() == b"body" && root.ty() == b"config_file";
        stack.extend(children.into_iter().rev().map(|n| (n, depth + 1, top_body)));
    }
    out
}
