use super::*;

// The Swift grammar reads `Box<Int>.make()` as `Box < (Int > .make())`.
// Exactly that shape, with no space around the angle brackets and the dot
// right after `>`, is a call on the generic type `Box`: returns the type
// name's start, the span of `<Int>` and the end of the `.`.
pub(super) fn swift_generic_call(n: Node) -> Option<(usize, (usize, usize), usize)> {
    if n.ty() != b"comparison_expression" {
        return None;
    }
    let outer = n.all_children();
    let [name, lt, inner] = outer.as_slice() else {
        return None;
    };
    if name.ty() != b"simple_identifier"
        || lt.ty() != b"<"
        || inner.ty() != b"comparison_expression"
    {
        return None;
    }
    let parts = inner.all_children();
    let [arg, gt, call] = parts.as_slice() else {
        return None;
    };
    if !matches!(arg.ty(), b"simple_identifier" | b"user_type") || gt.ty() != b">" {
        return None;
    }
    let prefix = call
        .children()
        .into_iter()
        .next()
        .filter(|p| call.ty() == b"call_expression" && p.ty() == b"prefix_expression")?;
    let dot = prefix
        .all_children()
        .into_iter()
        .next()
        .filter(|d| d.ty() == b".")?;
    let tight = name.end() == lt.start() && gt.end() == dot.start();
    tight.then_some((name.start(), (lt.start(), gt.end()), dot.end()))
}
