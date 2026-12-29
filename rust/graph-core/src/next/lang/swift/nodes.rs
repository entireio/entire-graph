use super::*;
use Kind::*;

fn swift(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        b"class_declaration"
        | b"class_definition"
        | b"abstract_class_declaration"
        | b"object_definition"
            if n.all_children().iter().any(|c| c.ty() == b"extension") =>
        {
            return None
        }
        b"protocol_declaration" => Protocol,
        b"typealias_declaration" | b"associatedtype_declaration" => Type,
        b"protocol_function_declaration" => {
            return Some((Method, n.child(b"simple_identifier")?.text(src)))
        }
        b"init_declaration" => return Some((Method, b"init")),
        b"deinit_declaration" => return Some((Method, b"deinit")),
        _ => return declaration(n, src, _local),
    };
    Some((kind, n.ident(src)))
}

fn swift_fields(n: Node, src: &[u8], _local: bool) -> Vec<&[u8]> {
    match n.ty() {
        b"enum_entry" => entries(n, src, usize::MAX),
        b"protocol_property_declaration" => {
            return n
                .child(b"pattern")
                .and_then(|p| p.child(b"simple_identifier"))
                .map(|c| vec![c.text(src)])
                .unwrap_or_default()
        }
        b"property_declaration" => {
            // A let or var in a function, closure, accessor or other
            // statement list is a local, not a stored property.
            let mut parent = unsafe { ts_node_parent(n) };
            if parent.ty() == b"ERROR" && parent.children().len() == 1 {
                parent = unsafe { ts_node_parent(parent) };
            }
            if !matches!(parent.ty(), b"class_body" | b"enum_class_body") {
                return vec![];
            }
            property(n, src)
        }
        _ => vec![],
    }
}

fn enter(n: Node, src: &[u8], ctx: &mut Context, out: &mut Declarations) -> Enter {
    if n.ty() == b"class_declaration" && n.all_children().iter().any(|c| c.ty() == b"extension") {
        // An extension scopes its children, but does not re-declare the class.
        let ty = n
            .field(b"name")
            .map_or_else(|| n.ident(src), |v| v.text(src));
        let name = trim(ty.split(|&b| b == b'<').next().unwrap_or_default());
        ctx.owner = Some(out.emit(n, Class, None, name, SCOPE_ONLY));
    }
    Enter::Continue
}
pub(in crate::syntax) const SWIFT: Rules = Rules {
    declare: swift,
    members: &[b"associatedtype_declaration", b"typealias_declaration"],
    fields: Some(swift_fields),
    enum_scope: true,
    nested_callables: true,
    enter: Some(enter),
    flags: |n, callable, local| {
        if callable && n.parent().is_some_and(|p| p.ty() == b"protocol_body") {
            BODYLESS
        } else {
            flags(n, callable, local)
        }
    },
    ..Rules::DEFAULT
};
