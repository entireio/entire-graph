//! Lambda parameters own only the body expression or block. The parser
//! distinguishes that extent from arguments and statements that follow it.
use super::{receiver_tree, ts_tree_root_node, Diagnostic, File};
use std::ops::Range;

pub(crate) struct Parameter {
    pub(crate) name: String,
    pub(crate) ty: String,
    pub(crate) range: Range<usize>,
}

pub(crate) fn parameters(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Vec<Parameter>, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let mut pending = vec![unsafe { ts_tree_root_node(tree.0) }];
    let mut parameters = vec![];
    while let Some(n) = pending.pop() {
        let children = n.children();
        let args = match n.ty() {
            b"lambda_expression" => n.field(b"parameters"),
            b"catch_clause" => children
                .iter()
                .copied()
                .find(|c| c.ty() == b"catch_formal_parameter"),
            _ => None,
        };
        pending.extend(children.into_iter().rev());
        let (Some(args), Some(body)) = (args, n.field(b"body")) else {
            continue;
        };
        let bindings = match args.ty() {
            b"formal_parameters" | b"inferred_parameters" => args.children(),
            _ => vec![args],
        };
        for param in bindings {
            let Some(name) = param
                .field(b"name")
                .or_else(|| (param.ty() == b"identifier").then_some(param))
            else {
                continue;
            };
            let ty = param
                .field(b"type")
                .or_else(|| {
                    param
                        .children()
                        .into_iter()
                        .find(|c| c.ty() == b"catch_type")
                })
                .map_or("", |ty| &source[ty.start()..ty.end()]);
            // Implicit parameters and union catches still hide the field.
            let ty = if ty == "var" || ty.contains('|') {
                ""
            } else {
                ty
            };
            parameters.push(Parameter {
                name: source[name.start()..name.end()].to_owned(),
                ty: ty.to_owned(),
                range: body.start()..body.end(),
            });
        }
    }
    parameters.sort_by_key(|p| p.range.start);
    Ok(parameters)
}
