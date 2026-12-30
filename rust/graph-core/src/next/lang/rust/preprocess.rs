use super::*;

pub(super) fn unwrap_macro(n: Node, src: &mut [u8]) -> bool {
    let Some(name) = n.field(b"macro") else {
        return false;
    };
    let name = name
        .text(src)
        .rsplit(|&b| b == b':')
        .next()
        .unwrap_or_default();
    if !CFG_NAME.is_match(name) {
        return false;
    }
    let Some(body) = n
        .children()
        .into_iter()
        .rev()
        .find(|c| c.ty() == b"token_tree")
    else {
        return false;
    };
    if body.end() <= body.start() + 1 || src[body.start()] != b'{' {
        return false;
    }
    let mut pos = n.start();
    if CFG_IF.is_match(&src[body.start() + 1..body.end() - 1]) {
        for branch in body.children() {
            if branch.ty() == b"token_tree"
                && branch.end() > branch.start() + 1
                && src[branch.start()] == b'{'
            {
                blank(&mut src[pos..branch.start() + 1]);
                pos = branch.end() - 1;
            }
        }
    } else {
        blank(&mut src[pos..body.start() + 1]);
        pos = body.end() - 1;
    }
    blank(&mut src[pos..n.end()]);
    true
}

pub(in super::super) fn rust(input: &[u8]) -> Vec<u8> {
    rust_with_tree(input).0
}

// The last macro scan already parsed the exact output if the pass made
// no substitutions. Never hand an errored tree to declaration recovery,
// which uses its own parser timing and retry budget.
pub(in super::super) fn rust_with_tree(input: &[u8]) -> (Vec<u8>, Option<super::super::Tree>) {
    let mut src = input.to_vec();
    let i = first_token(input);
    if input[i..].starts_with(b"#!") {
        let start = i + 2;
        let gap = input[start..]
            .iter()
            .take_while(|c| c.is_ascii_whitespace())
            .count();
        if input.get(start + gap) == Some(&b'[') && input[start..start + gap].contains(&b'\n') {
            src[i..start + gap].rotate_left(2);
        }
    }
    if !CFG_HINT.is_match(input) {
        return (src, None);
    }
    let mut parser = super::super::Parser::new(unsafe { super::super::tree_sitter_rust() });
    for _ in 0..8 {
        let Some(tree) = parser.parse(&src) else {
            break;
        };
        let root = unsafe { super::super::ts_tree_root_node(tree.0) };
        let mut stack = vec![(root, 0)];
        let mut changed = false;
        while let Some((n, depth)) = stack.pop() {
            if depth >= super::super::LIMIT {
                continue;
            }
            let item_position = matches!(n.ty(), b"source_file" | b"declaration_list");
            for child in n.children() {
                if item_position
                    && child.ty() == b"macro_invocation"
                    && unwrap_macro(child, &mut src)
                {
                    changed = true
                } else {
                    stack.push((child, depth + 1))
                }
            }
        }
        if !changed {
            return (src, (!root.has_error()).then_some(tree));
        }
    }
    (src, None)
}
