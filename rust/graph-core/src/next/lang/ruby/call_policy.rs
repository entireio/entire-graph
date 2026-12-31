use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Ruby" => Rules {
            needed: |src| src.windows(3).any(|s| s == b"def"),
            collect,
            // Whitespace alone would bind a preceding expression to the
            // declaration's parameter list across a newline.
            replacement: Some(b';'),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

fn collect(root: Node, _: &[u8], _: bool) -> Masks {
    let ranges = walk(root, |n, _, state| {
        let ranges = &mut state.ranges;
        match n.ty() {
            b"method" | b"singleton_method" => {
                // Keep calls inside computed receivers and default values.
                // A bare receiver left before the parameter list would turn
                // def Invoice.render() into an apparent Invoice() call.
                if let Some(name) = n.field(b"name") {
                    let mut start = n.start();
                    if n.ty() == b"singleton_method" {
                        // The receiver parentheses are direct children of the
                        // declaration. Parameter parentheses belong to its list.
                        for token in n.all_children() {
                            if token.start() >= name.start() {
                                break;
                            }
                            match token.ty() {
                                b"(" => ranges.push(start..token.start()),
                                b")" => start = token.end(),
                                _ => {}
                            }
                        }
                    }
                    ranges.push(start..name.end());
                }
                false
            }
            _ => false,
        }
    });
    (ranges, false)
}
