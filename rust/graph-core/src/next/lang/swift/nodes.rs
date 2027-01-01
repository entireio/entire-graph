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
        b"subscript_declaration" => return Some((Method, b"subscript")),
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
    initializer_type: named_type,
    split_fields: Some(split_fields),
    binding_metadata: Some(binding_metadata),
    nested: |n, _, ctx, _| {
        named_type(n)
            && !ctx.callable
            && n.parent()
                .is_some_and(|body| matches!(body.ty(), b"class_body" | b"enum_class_body"))
    },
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

fn named_type(n: Node) -> bool {
    matches!(n.ty(), b"class_declaration" | b"protocol_declaration")
}

fn split_fields(n: Node, src: &[u8], ctx: &Context, out: &mut Declarations) -> bool {
    if n.ty() != b"property_declaration" {
        return false;
    }
    let tokens = n.all_children();
    if !tokens.iter().any(|c| c.ty() == b",") {
        return false;
    }
    for binding in swift_receivers::property_bindings(&tokens) {
        let pattern = binding.pattern;
        let row = out.emit(pattern, Field, ctx.owner, trim(pattern.text(src)), ELEMENT);
        let line = unsafe { ts_node_start_point(pattern).row as usize + 1 };
        out.elements
            .insert(row, (pattern.start(), binding.end, line));
    }
    true
}

fn binding_metadata(
    row: &Row,
    src: &[u8],
    mut e: Entity,
    element: Option<(usize, usize, usize)>,
) -> Entity {
    let n = row.node;
    let header = |end: usize| normalize(&String::from_utf8_lossy(&src[n.start()..end]));
    if n.ty() == b"subscript_declaration" {
        if let Some(body) = n.child(b"computed_property") {
            e.signature = header(body.start()).trim_end().to_owned();
        }
        e.fingerprint = fingerprint(
            &e,
            &String::from_utf8_lossy(&src[e.source_start_byte..e.source_end_byte]),
        );
    } else if row.kind == Kind::Field {
        let pattern = if let Some((start, end, line)) = element {
            e.source_end_byte = end;
            e.end_line = line + src[start..end].iter().filter(|&&b| b == b'\n').count();
            if let Some(annotation) = n.sibling(true).filter(|t| t.ty() == b"type_annotation") {
                let Some(ty) = annotation.field(b"name") else {
                    return e;
                };
                let ty = String::from_utf8_lossy(ty.text(src));
                e.signature.push(' ');
                e.signature.push_str(&ty);
                e.fingerprint = hash(&normalize(&e.signature));
                if annotation.end() == end {
                    e.body_hash = hash(&ty);
                    return e;
                }
            }
            n
        } else if n.ty() == b"property_declaration" && n.field(b"value").is_some() {
            let Some(pattern) = n.child(b"pattern") else {
                return e;
            };
            pattern
        } else {
            return e;
        };
        // Splitting a declaration must not change the hash of an unchanged binding.
        let body = &src[pattern.end()..e.source_end_byte];
        e.body_hash = hash(&normalize(&String::from_utf8_lossy(body)));
    }
    e
}
