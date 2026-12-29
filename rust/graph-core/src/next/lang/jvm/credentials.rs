use super::*;

// The name and value of a parameter default: Python `name=value` and
// `name: T = value`, JavaScript `name = value` (also inside a destructuring
// pattern), and TypeScript parameters with an initializer.
pub(super) fn kotlin_comment(n: Node) -> bool {
    matches!(n.ty(), b"comment" | b"line_comment" | b"multiline_comment")
}

// Kotlin exposes the parameter and default as named siblings with an
// anonymous '=' between them. Only skip parsed comments, on either side.
pub(super) fn kotlin_default(mut before: Node, src: &[u8]) -> Option<Node> {
    let mut assigned = false;
    loop {
        let next = before.sibling(true)?;
        match trim(&src[before.end()..next.start()]) {
            b"=" if !assigned => assigned = true,
            b"" => {}
            _ => return None,
        }
        if !kotlin_comment(next) {
            return assigned.then_some(next);
        }
        before = next;
    }
}
