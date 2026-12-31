use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "PHP" => Rules {
            needed: |src| src.windows(3).any(|s| s == b"..."),
            collect,
            ..Rules::typed()
        },
        _ => Rules::default(),
    }
}

fn collect(root: Node, _: &[u8], _: bool) -> Masks {
    let ranges = walk(root, |n, children, _| {
        n.ty() == b"arguments" && children.iter().any(|c| c.ty() == b"variadic_placeholder")
    });
    (ranges, false)
}
