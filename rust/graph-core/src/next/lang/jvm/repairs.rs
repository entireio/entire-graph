use super::*;

pub(super) fn recover(parser: &mut Parser, tree: Tree, src: &[u8], root: Node) -> Tree {
    let mut masked = src.to_vec();
    // Reuse only existing whitespace at a verified member end.
    // Offsets must continue to refer to the original source.
    // Older grammars can wrap an entire one-line companion in
    // ERROR, leaving no class_body nodes to inspect. In that
    // case the inner member and companion each need a separator.
    let code = crate::c::strip(src);
    static COMPANION: std::sync::LazyLock<crate::next::pattern::bytes::Regex> =
        std::sync::LazyLock::new(|| {
            crate::next::pattern::bytes::Regex::new(
                r"\bcompanion[ \t]+object[ \t]*(?:\w+[ \t]*)?\{[ \t]*(?:fun|val|var)\b[^{}\n]+?([ \t])\}[ \t]*([ \t])\}",
            )
        });
    for cap in COMPANION.captures_iter(&code) {
        for i in [1, 2] {
            let Some(separator) = cap.get(i) else {
                continue;
            };
            let at = separator.start();
            if src[at].is_ascii_whitespace() {
                masked[at] = b';';
            }
        }
    }
    separate_kotlin_members(root, &mut masked);
    if masked != src {
        if let Some(next) = parser.parse(&masked) {
            if !unsafe { ts_tree_root_node(next.0) }.has_error() {
                return next;
            }
        }
    }
    // A one-line nested class can swallow the outer declaration into
    // ERROR. Accept a retry only when a separator ends a nested class.
    // Semicolons preserve both byte offsets and source line numbers.
    if kotlin_members::separate_closing_braces(root, &mut masked, b';') {
        // Separating the braces may expose a previously missing
        // class_body whose last member also needs a separator.
        for pass in 0..2 {
            let Some(next) = parser.parse(&masked) else {
                break;
            };
            let retry = unsafe { ts_tree_root_node(next.0) };
            if !retry.has_error() {
                if recovered_nested_class(retry, src, &masked) {
                    return next;
                }
                break;
            }
            if pass != 0 || !separate_kotlin_members(retry, &mut masked) {
                break;
            }
        }
    }
    tree
}

fn separate_kotlin_members(root: Node, masked: &mut [u8]) -> bool {
    let mut changed = false;
    for at in kotlin_member_ends(root, masked) {
        if matches!(masked.get(at), Some(b' ' | b'\t')) {
            masked[at] = b';';
            changed = true;
        }
    }
    changed
}

fn recovered_nested_class(root: Node, src: &[u8], masked: &[u8]) -> bool {
    let mut pending = vec![(root, 0)];
    while let Some((n, depth)) = pending.pop() {
        if depth >= LIMIT {
            continue;
        }
        for child in n.children() {
            if matches!(n.ty(), b"class_body" | b"enum_class_body")
                && child.ty() == b"class_declaration"
                && src.get(child.end()) != masked.get(child.end())
            {
                return true;
            }
            pending.push((child, depth + 1));
        }
    }
    false
}
