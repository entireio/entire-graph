use super::*;

#[path = "call_sites.rs"]
mod sites;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        needed: |_| true,
        collect,
        validate: Some(go_dispatch::validate_calls),
        // A masked local callee must still separate the previous expression
        // from the call's argument list across a newline.
        replacement: Some(b';'),
        ..Rules::default()
    }
}

fn collect(root: Node, src: &[u8], clean: bool) -> Masks {
    let mut checked_go = if clean {
        std::str::from_utf8(src).ok()
    } else {
        None
    };
    let ranges = walk(root, |n, children, state| {
        if checked_go.is_some_and(|source| {
            crate::syntax::registrations::go_route_callee(n, source).is_some()
        }) {
            checked_go = None;
        }
        // A local is active only after its own declaration, so the initializer
        // in a short declaration can still call the outer name.
        let params = &mut state.params;
        let ranges = &mut state.ranges;
        match n.ty() {
            b"interface_type" => {
                // Exclude method signatures from call sites. Array lengths
                // can still contain expressions, so check actual calls in
                // the pruned subtree before ruling out a route candidate.
                if let Some(source) = checked_go {
                    let mut pending = std::mem::take(children);
                    while let Some(part) = pending.pop() {
                        if crate::syntax::registrations::go_route_callee(part, source).is_some() {
                            checked_go = None;
                            break;
                        }
                        pending.extend(part.children());
                    }
                }
                true
            }
            b"function_declaration" | b"method_declaration" | b"func_literal" => {
                // Parameters, the receiver and named results shadow
                // package-level and imported functions in the body.
                for list in children.iter().filter(|c| c.ty() == b"parameter_list") {
                    for param in list.children() {
                        for id in param
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"identifier")
                        {
                            params.push((id.text(src), n.start(), n.end()));
                        }
                    }
                }
                false
            }
            // `switch v := x.(type)` binds v in every case of the switch.
            b"type_switch_statement" => {
                if let Some(alias) = n.field(b"alias") {
                    // The alias is bound in the case clauses, after the
                    // operand: `switch v := v().(type)` calls the outer v.
                    let from = n.field(b"value").map_or(alias.end(), |value| value.end());
                    for id in alias
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"identifier")
                    {
                        params.push((id.text(src), from, n.end()));
                    }
                }
                false
            }
            b"short_var_declaration" | b"var_spec" | b"range_clause" | b"receive_statement" => {
                let names = if n.ty() == b"var_spec" {
                    children
                        .iter()
                        .filter(|c| c.ty() == b"identifier")
                        .copied()
                        .collect()
                } else {
                    n.field(b"left")
                        .map(|left| {
                            left.children()
                                .into_iter()
                                .filter(|c| c.ty() == b"identifier")
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                };
                if let Some(end) = sites::go_scope_end(n) {
                    for id in names {
                        params.push((id.text(src), n.end(), end));
                    }
                }
                false
            }
            b"call_expression" => {
                if let Some(callee) = n.field(b"function").filter(|c| c.ty() == b"identifier") {
                    if params
                        .iter()
                        .any(|&(name, from, _)| name == callee.text(src) && from <= callee.start())
                    {
                        ranges.push(callee.start()..callee.end());
                    }
                }
                false
            }
            _ => false,
        }
    });
    (ranges, checked_go.is_some())
}
