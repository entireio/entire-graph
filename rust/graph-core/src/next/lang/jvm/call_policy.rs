use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Java" => Rules::typed(),
        "Kotlin" => Rules {
            needed: |src| src.windows(2).any(|s| s == b"->"),
            collect,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

fn collect(root: Node, src: &[u8], _: bool) -> Masks {
    let ranges = walk(root, |n, children, state| {
        let params = &mut state.params;
        let ranges = &mut state.ranges;
        match n.ty() {
            b"lambda_literal" => {
                if let Some(list) = children.iter().find(|c| c.ty() == b"lambda_parameters") {
                    for param in list.children() {
                        for id in param
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"simple_identifier")
                        {
                            params.push((id.text(src), 0, n.end()));
                        }
                    }
                }
                false
            }
            b"call_expression" => {
                // Only a bare callee can be mistaken for a member call.
                // Retain receiver, declaration and argument text for inference.
                if let Some(callee) = children.first().filter(|c| c.ty() == b"simple_identifier") {
                    if params.iter().any(|&(name, _, _)| name == callee.text(src)) {
                        ranges.push(callee.start()..callee.end());
                    }
                }
                false
            }
            _ => false,
        }
    });
    (ranges, false)
}
