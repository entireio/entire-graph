use super::*;

// Only climb the value side of a TypeScript assertion. A type query on
// the other side can itself contain import(), but supplies no binding.
pub(super) fn loader_value(mut value: Node) -> Node {
    while let Some(parent) = value.parent() {
        let children = || {
            parent
                .children()
                .into_iter()
                .filter(|n| n.ty() != b"comment")
        };
        let operand = match parent.ty() {
            b"as_expression"
            | b"satisfies_expression"
            | b"non_null_expression"
            | b"parenthesized_expression" => children().next(),
            b"type_assertion" => children().next_back(),
            _ => break,
        };
        if !operand.is_some_and(|n| n.start() == value.start() && n.end() == value.end()) {
            break;
        }
        value = parent;
    }
    value
}

// Only the fulfillment handler's first argument receives the module.
pub(super) fn import_callback(call: Node, src: &[u8]) -> Option<Node> {
    let member = call.parent().filter(|n| n.ty() == b"member_expression")?;
    if member.field(b"object")?.start() != call.start()
        || member.field(b"property")?.text(src) != b"then"
    {
        return None;
    }
    let then = member.parent().filter(|n| n.ty() == b"call_expression")?;
    let first = |n: Node| n.children().into_iter().find(|n| n.ty() != b"comment");
    let callback = first(then.field(b"arguments")?)?;
    if !matches!(callback.ty(), b"arrow_function" | b"function_expression") {
        return None;
    }
    let param = callback
        .field(b"parameter")
        .or_else(|| first(callback.field(b"parameters")?))?;
    let param = param.field(b"pattern").unwrap_or(param);
    (param.ty() == b"identifier").then_some(param)
}

// A direct assignment can bind the module, a selected export, or individual
// members of a destructuring pattern. Never bind the result of a chained call.
pub(super) fn loader_bindings(
    call: Node,
    require: bool,
    patterns: &mut Vec<(Node, Node)>,
) -> Vec<LoaderBinding> {
    let Some(mut parent) = call.parent() else {
        return vec![];
    };
    // A dynamic import produces a promise until awaited.
    if !require && parent.ty() != b"await_expression" {
        return vec![];
    }
    let mut member = None;
    if parent.ty() == b"member_expression" {
        member = parent
            .field(b"property")
            .filter(|p| p.ty() == b"property_identifier");
        if member.is_none() {
            return vec![];
        }
        let Some(next) = loader_value(parent).parent() else {
            return vec![];
        };
        parent = next;
    }
    if parent.ty() == b"await_expression" {
        let Some(next) = loader_value(parent).parent() else {
            return vec![];
        };
        parent = next;
    }
    if parent.ty() != b"variable_declarator" {
        return vec![];
    }
    let Some(name) = parent.field(b"name") else {
        return vec![];
    };
    if name.ty() == b"identifier" {
        return vec![LoaderBinding::new(name, member, Some(parent.start()))];
    }
    if name.ty() != b"object_pattern" || member.is_some() {
        return vec![];
    }
    name.children()
        .into_iter()
        .filter_map(|item| {
            let (local, export) = match item.ty() {
                b"shorthand_property_identifier_pattern" => (item, item),
                b"pair_pattern" => (
                    item.field(b"value").filter(|n| n.ty() == b"identifier")?,
                    item.field(b"key")
                        .filter(|n| n.ty() == b"property_identifier")?,
                ),
                _ => return None,
            };
            patterns.push((local, parent));
            Some(LoaderBinding::new(
                local,
                Some(export),
                Some(parent.start()),
            ))
        })
        .collect()
}
