use super::*;
use Kind::*;

fn csharp(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        // The C# mask parses extension blocks as nested classes so the
        // grammar sees their members. Keep the enclosing static owner.
        b"class_declaration"
        | b"class_definition"
        | b"abstract_class_declaration"
        | b"object_definition"
            if n.text(src).starts_with(b"extension") =>
        {
            return None
        }
        b"record_declaration" => Class,
        b"delegate_declaration" => Type,
        b"constructor_declaration" | b"compact_constructor_declaration" => Method,
        _ => return declaration(n, src, false),
    };
    Some((kind, n.ident(src)))
}

fn fsharp(n: Node, src: &[u8], local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        b"type_definition" => return Some((Type, n.find(&[b"type_name"])?.ident(src))),
        b"named_module" | b"module_defn" => {
            return Some((
                Module,
                n.field(b"name")
                    .or_else(|| n.child(b"identifier"))?
                    .text(src),
            ))
        }
        b"function_or_value_defn" => {
            if let Some(head) = n.child(b"function_declaration_left") {
                return Some((Function, head.child(b"identifier")?.text(src)));
            }
            let name = n
                .child(b"value_declaration_left")?
                .find(&[b"identifier_pattern"])?
                .ident(src);
            if n.field(b"body")
                .is_some_and(|b| matches!(b.ty(), b"fun_expression" | b"function_expression"))
            {
                return Some((Function, name));
            }
            if local {
                return None;
            }
            return Some((Variable, name));
        }
        b"member_defn" => {
            // A leading [<Attribute>] also contains identifiers. Look for
            // the binding head inside the method before trying other members.
            let head = n
                .child(b"method_or_prop_defn")
                .unwrap_or(n)
                .find(&[b"property_or_ident", b"identifier"])?;
            let name = head.text(src).rsplit(|&b| b == b'.').next()?;
            return Some((Method, name));
        }
        _ => declaration(n, src, local),
    }
}

fn csharp_fields(n: Node, src: &[u8], _local: bool) -> Vec<&[u8]> {
    match n.ty() {
        b"field_declaration" => fields(n, src),
        b"property_declaration" => property(n, src),
        b"enum_member_declaration" => return vec![n.ident(src)],
        _ => vec![],
    }
}

fn fsharp_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    let header = |end: usize| normalize(&String::from_utf8_lossy(&src[n.start()..end]));
    let end = match n.ty() {
        b"named_module" => n.field(b"name").map(Node::end),
        b"module_defn" => n.child(b"identifier").map(Node::end),
        b"type_definition" => n
            .children()
            .into_iter()
            .find(|c| c.ty().ends_with(b"_type_defn"))
            .and_then(|c| c.field(b"block"))
            .map(Node::start),
        b"member_defn" => n
            .child(b"method_or_prop_defn")
            .and_then(|c| c.children().last().copied())
            .map(Node::start),
        _ => None,
    };
    if let Some(end) = end.filter(|&end| end > n.start()) {
        e.signature = header(end).trim_end_matches(['=', ':', ' ']).to_owned()
    }
    finish_metadata(src, e)
}

pub(in crate::syntax) const CSHARP: Rules = Rules {
    declare: csharp,
    nested: |_, kind, _, _| matches!(kind, Class | Struct | Interface | Enum),
    members: &[b"delegate_declaration"],
    fields: Some(csharp_fields),
    enum_scope: true,
    metadata: |row, src, e| field_metadata(row, src, e, |e, ty| e.body_hash = hash(ty)),
    ..Rules::DEFAULT
};

// Razor strips the synthetic outer class after extraction. Retain its
// ownership chain on nested classes, including their fields and methods.
pub(in crate::syntax) const RAZOR: Rules = Rules {
    members: &[b"delegate_declaration", b"class_declaration"],
    ..CSHARP
};

pub(in crate::syntax) const FSHARP: Rules = Rules {
    declare: fsharp,
    metadata: fsharp_metadata,
    own_functions: false,
    child: Some(|n, ctx| {
        if matches!(n.ty(), b"function_or_value_defn" | b"member_defn") {
            ctx.nested_let = true;
        }
    }),
    ..Rules::DEFAULT
};

#[test]
fn fsharp_attributed_members_keep_the_declared_name() {
    let src = r#"namespace Samples

#if AUTO
[<AutoOpen>]
#endif
module Shapes =
    ///
    type Shape =
#if HIDDEN
        internal
#endif
        | Circle of radius: float

    type Tools =
        [<System.Obsolete>]
        static member Radius(shape: Shape) =
            match shape with
            | Circle radius -> radius
"#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            path: "Shapes.fs".into(),
            id: "file:Shapes.fs".into(),
            language: "F#".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let file = &inv.files[0];
    assert!(file.failures.is_empty(), "{:?}", file.failures);
    let methods: Vec<_> = file
        .symbols
        .iter()
        .filter(|s| s.kind == "method")
        .map(|s| (s.name.as_str(), s.start_line))
        .collect();
    assert_eq!(methods, [("Radius", 15)]);
}
