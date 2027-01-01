use super::*;
use Kind::*;

// The PHP mask parses a constant in an enum body as a case. In the original
// source its `case` keyword token is `const` or a modifier instead. Check
// the token, not the node: a node starts at its attributes.
fn php_enum_const(n: Node, src: &[u8]) -> bool {
    n.all_children()
        .into_iter()
        .find(|c| c.ty() == b"case")
        .is_some_and(|keyword| !src[keyword.start()..keyword.end()].eq_ignore_ascii_case(b"case"))
}

// The byte ranges of a masked enum constant's elements, each `NAME = value`
// as a const_element would span it, read from the original source.
fn php_const_elements(n: Node, src: &[u8]) -> Vec<(usize, usize)> {
    let Some(name) = n.child(b"name") else {
        return Vec::new();
    };
    let base = name.start();
    let comments = crate::syntax::mask::php_blank_comments(&src[base..n.end()], true);
    let code = crate::syntax::mask::php_blank_code(&src[base..n.end()], true);
    let mut spans = Vec::new();
    let (mut depth, mut from) = (0usize, 0);
    for (i, &c) in code.iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' | b';' if depth == 0 => {
                spans.push((from, i));
                from = i + 1;
            }
            _ => {}
        }
    }
    spans.push((from, code.len()));
    // Trim with comments blanked, so a comment around an element is not
    // part of it; string literals stay.
    spans
        .into_iter()
        .filter_map(|(a, b)| {
            let text = &comments[a..b];
            let lead = text.len() - text.trim_ascii_start().len();
            let text = text.trim_ascii();
            (!text.is_empty()).then(|| (base + a + lead, base + a + lead + text.len()))
        })
        .collect()
}

fn php_const_name(src: &[u8], start: usize) -> &[u8] {
    let len = src[start..]
        .iter()
        .take_while(|&&c| c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80)
        .count();
    &src[start..start + len]
}

fn php(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        b"const_element" => Variable,
        _ => return declaration(n, src, _local),
    };
    Some((kind, n.ident(src)))
}

fn php_fields(n: Node, src: &[u8], _local: bool) -> Vec<&[u8]> {
    match n.ty() {
        b"enum_case" if !php_enum_const(n, src) => return vec![n.ident(src)],
        _ => vec![],
    }
}

fn enter(n: Node, src: &[u8], ctx: &mut Context, out: &mut Declarations) -> Enter {
    // The PHP mask parses an enum constant as one bare case. Publish
    // each of its elements as the class constant it is.
    if n.ty() == b"enum_case" && php_enum_const(n, src) {
        let mut line = unsafe { ts_node_start_point(n).row as usize + 1 };
        let mut at = n.start();
        for (start, end) in php_const_elements(n, src) {
            line += src[at..start].iter().filter(|&&b| b == b'\n').count();
            at = start;
            let row = out.emit(n, Variable, ctx.owner, php_const_name(src, start), ELEMENT);
            out.elements.insert(row, (start, end, line));
        }
        return Enter::Skip;
    }
    Enter::Continue
}
pub(in crate::syntax) const PHP: Rules = Rules {
    declare: php,
    members: &[b"const_element"],
    fields: Some(php_fields),
    enum_scope: true,
    nested_callables: true,
    enter: Some(enter),
    elements: true,
    ..Rules::DEFAULT
};
