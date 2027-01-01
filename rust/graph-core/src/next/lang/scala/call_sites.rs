use super::*;

pub(super) fn scala_callee(n: Node, children: &[Node]) -> Option<Node> {
    if n.ty() == b"infix_expression" {
        let op = n.field(b"operator").filter(|op| op.ty() == b"identifier")?;
        return scala::infix_arguments(n.field(b"right")?).map(|_| op);
    }
    if !matches!(n.ty(), b"instance_expression" | b"call_expression")
        || n.field(b"arguments")?.ty() != b"arguments"
    {
        return None;
    }
    // Unwrap only the head. Type arguments, qualified names, bare type
    // applications and extractor patterns are not direct invocations.
    match n.ty() {
        b"instance_expression" => children.iter().find_map(|c| match c.ty() {
            b"type_identifier" => Some(*c),
            b"generic_type" => c.field(b"type").filter(|t| t.ty() == b"type_identifier"),
            _ => None,
        }),
        b"call_expression" => {
            let head = n.field(b"function")?;
            let name = match head.ty() {
                b"generic_function" => head.field(b"function")?,
                _ => head,
            };
            (name.ty() == b"identifier").then_some(name)
        }
        _ => None,
    }
}
