//! Julia's parser accepts a spaced range colon and attaches a trailing
//! identifier to a docstring. The grammar may instead parse a quote or
//! insert a missing adjoint operator. Repair only these error shapes.
use super::*;

fn horizontal(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|b| matches!(b, b' ' | b'\t'))
}

fn range(src: &[u8], masked: &mut [u8], end: usize, colon: usize) {
    if end < colon
        && horizontal(&src[end..colon])
        && src.get(colon) == Some(&b':')
        && matches!(src.get(colon + 1), Some(b' ' | b'\t'))
    {
        // Move only the colon across trivia. Both operands keep their spans.
        masked[end..=colon].rotate_right(1);
    }
}

pub(super) fn mask(root: Node, src: &[u8], masked: &mut [u8]) {
    let mut pending = vec![(root, 0, false)];
    while let Some((node, depth, top_level)) = pending.pop() {
        if depth >= LIMIT || !node.has_error() {
            continue;
        }
        let children = node.children();
        if let [left, right] = children.as_slice() {
            match node.ty() {
                b"return_statement" if left.ty() == b"ERROR" => {
                    if right.ty() == b"quote_expression"
                        && left
                            .text(src)
                            .iter()
                            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    {
                        range(src, masked, left.end(), right.start());
                    } else if let [expr, op] = left.all_children().as_slice() {
                        if expr.ty() == b"parenthesized_expression"
                            && !expr.has_error()
                            && op.ty() == b":"
                        {
                            range(src, masked, expr.end(), op.start());
                        }
                    }
                }
                b"juxtaposition_expression" if left.ty() == b"adjoint_expression" => {
                    if let [expr, op] = left.all_children().as_slice() {
                        if op.ty() != b"'" || op.start() != op.end() || expr.has_error() {
                            continue;
                        }
                        if expr.ty() == b"call_expression" && right.ty() == b"call_expression" {
                            range(src, masked, expr.end(), right.start());
                        } else if top_level
                            && expr.ty() == b"string_literal"
                            && expr.text(src).starts_with(b"\"\"\"")
                            && right.ty() == b"identifier"
                            && horizontal(&src[expr.end()..right.start()])
                            && matches!(src.get(node.end()), None | Some(b'\n' | b'\r'))
                        {
                            masked[expr.end()] = b';';
                        }
                    }
                }
                _ => {}
            }
        }
        let outer = matches!(node.ty(), b"source_file" | b"module_definition");
        pending.extend(children.into_iter().map(|c| (c, depth + 1, outer)));
    }
}

#[test]
fn julia_spaced_ranges_and_doc_targets_preserve_offsets() {
    let src = br#"
module Search
function block(a, b)
    if a < b
        return a : b
    end
    return (b + 1) : (a - 1)
end
between(v, x) = first(v, x) : last(v, x)
"""
sample : value
""" between
choice(flag) = flag ? "before : after" : "not selected"
end
"#;
    let p = crate::syntax::parse("search.jl", "Julia", src);
    assert!(p.failures.is_empty(), "{:?}", p.failures);
    for name in ["between", "choice"] {
        let e = p
            .entities
            .iter()
            .find(|e| e.name.ends_with(name))
            .expect("method");
        assert!(src[e.source_start_byte..].starts_with(name.as_bytes()));
    }
    let bad = crate::syntax::parse("bad.jl", "Julia", b"bad(x) = x ? 1 :\n");
    assert!(!bad.failures.is_empty());
}
