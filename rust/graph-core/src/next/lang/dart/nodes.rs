use super::*;
use Kind::*;

fn dart_body(n: Node) -> Option<Node> {
    let p = unsafe { ts_node_parent(n) };
    let head = if !p.id.is_null() && p.ty() == b"method_signature" {
        p
    } else {
        n
    };
    head.sibling(true).filter(|s| s.ty() == b"function_body")
}

fn dart(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        b"mixin_declaration" => Trait,
        b"method_signature" if n.child(b"operator_signature").is_some() => Method,
        b"type_alias" => {
            // Old-style typedefs put the return type before the alias.
            let mut names = n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"type_identifier");
            let name = if n.child(b"formal_parameter_list").is_some() {
                names.next_back()?
            } else {
                names.next()?
            };
            return Some((Type, name.text(src)));
        }
        b"extension_declaration" => {
            return Some((Type, n.field(b"name")?.text(src)));
        }
        b"constructor_signature"
        | b"constant_constructor_signature"
        | b"factory_constructor_signature"
        | b"redirecting_factory_constructor_signature" => {
            // Named constructors have a second identifier. A const
            // constructor wraps both identifiers in a qualified node.
            let head = n.child(b"qualified").unwrap_or(n);
            let name = head
                .children()
                .into_iter()
                .rev()
                .find(|c| c.ty() == b"identifier")?;
            return Some((Method, name.text(src)));
        }
        b"getter_signature" | b"setter_signature" => Method,
        b"function_signature" => Function,
        _ => return declaration(n, src, _local),
    };
    Some((kind, n.ident(src)))
}

fn dart_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    if let Some(body) = dart_body(n) {
        extended(&mut e, body, src)
    }
    finish_metadata(src, e)
}

pub(in crate::syntax) const DART: Rules = Rules {
    declare: dart,
    metadata: dart_metadata,
    flags: |n, callable, local| {
        if callable
            && (local
                || n.parent().is_some_and(|p| {
                    p.ty() == b"lambda_expression"
                        && p.parent()
                            .is_some_and(|d| d.ty() == b"local_function_declaration")
                }))
        {
            LOCAL
        } else {
            0
        }
    },
    ..Rules::DEFAULT
};
