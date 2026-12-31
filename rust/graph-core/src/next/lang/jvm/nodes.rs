use super::*;
use Kind::*;

fn java(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        b"record_declaration" => Class,
        // `@interface Audited` declares the annotation type `@Audited` uses.
        b"annotation_type_declaration" => Annotation,
        // JLS 9.6.1 defines annotation elements as no-argument methods.
        b"annotation_type_element_declaration" if crate::next::use_family("Java") => Method,
        b"constructor_declaration" | b"compact_constructor_declaration" => Method,
        b"enum_constant" if n.field(b"body").is_some() => Class,
        _ => return declaration(n, src, _local),
    };
    Some((kind, n.ident(src)))
}

fn kotlin(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    let kind = match n.ty() {
        b"object_declaration" => Class,
        b"companion_object" => {
            return Some((
                Class,
                n.child(b"type_identifier")
                    .map_or(b"Companion", |name| name.text(src)),
            ))
        }
        b"primary_constructor" | b"secondary_constructor" => return Some((Method, b"constructor")),
        b"anonymous_initializer" => return Some((Method, b"init")),
        b"function_declaration" => {
            return Some((Function, n.child(b"simple_identifier")?.text(src)))
        }
        _ => return declaration(n, src, _local),
    };
    Some((kind, n.ident(src)))
}

fn java_fields(n: Node, src: &[u8], _local: bool) -> Vec<&[u8]> {
    match n.ty() {
        b"field_declaration" => fields(n, src),
        // Constants with a class body already own their methods as classes.
        b"enum_constant" if n.field(b"body").is_none() => return vec![n.ident(src)],
        _ => vec![],
    }
}

fn kotlin_fields(n: Node, src: &[u8], local: bool) -> Vec<&[u8]> {
    match n.ty() {
        b"enum_entry" => entries(n, src, 1),
        b"class_parameter" => {
            // The production supplemental scan matches "class Name(" only,
            // excluding generic or explicitly annotated constructors.
            let ctor = unsafe { ts_node_parent(n) };
            if ctor.id.is_null() || !trim(ctor.text(src)).starts_with(b"(") {
                return vec![];
            }
            if src[..ctor.start()].trim_ascii_end().ends_with(b">") {
                return vec![];
            }
            if !n
                .all_children()
                .iter()
                .any(|c| matches!(c.text(src), b"val" | b"var"))
            {
                return vec![];
            }
            return n
                .child(b"simple_identifier")
                .map(|c| vec![c.text(src)])
                .unwrap_or_default();
        }
        b"property_declaration" => {
            let mut parent = unsafe { ts_node_parent(n) };
            // Without whitespace before the brace, the grammar wraps
            // the final property in a single error node.
            if parent.ty() == b"ERROR" && parent.children().len() == 1 {
                parent = unsafe { ts_node_parent(parent) };
            }
            if local || parent.ty() != b"class_body" {
                return vec![];
            }
            property(n, src)
        }
        _ => vec![],
    }
}

fn kotlin_metadata(row: &Row, src: &[u8], e: Entity) -> Entity {
    let n = row.node;
    field_metadata(row, src, e, |e, ty| {
        if n.ty() != b"class_parameter" {
            e.body_hash = hash(ty);
            return;
        }
        let before = &src[..n.start()];
        let blank = before.len() - before.trim_ascii_end().len();
        e.start_line = e.start_line.saturating_sub(
            before[before.len() - blank..]
                .iter()
                .filter(|&&b| b == b'\n')
                .count(),
        );
        // The Kotlin grammar may stop at a shorter masked default
        // argument. The original source through ',' or ')' defines the field.
        let end = src[n.end()..]
            .iter()
            .position(|&b| matches!(b, b',' | b')' | b'\n'))
            .map_or(n.end(), |i| n.end() + i);
        e.body_hash = hash(&normalize(&String::from_utf8_lossy(&src[n.start()..end])));
    })
}

pub(in crate::syntax) const JAVA: Rules = Rules {
    declare: java,
    annotation_scope: true,
    // A local or anonymous class can inherit the same context. Only a type
    // directly inside the declaring type's body is its member.
    nested: |n, kind, ctx, out| {
        matches!(kind, Class | Interface | Enum | Annotation)
            && ctx.owner.is_some_and(|owner| {
                n.parent()
                    .and_then(|body| match body.ty() {
                        b"class_body" | b"interface_body" | b"annotation_type_body" => {
                            body.parent()
                        }
                        b"enum_body_declarations" => body.parent().and_then(Node::parent),
                        _ => None,
                    })
                    .is_some_and(|decl| decl.id == out.rows[owner].node.id)
            })
    },
    members: &[b"enum_constant"],
    fields: Some(java_fields),
    enum_scope: true,
    ..Rules::DEFAULT
};

pub(in crate::syntax) const KOTLIN: Rules = Rules {
    declare: kotlin,
    nested: |n, _, ctx, out| {
        n.ty() == b"class_declaration"
            && ctx.owner.is_some_and(|owner| {
                n.parent()
                    .filter(|body| matches!(body.ty(), b"class_body" | b"enum_class_body"))
                    .and_then(Node::parent)
                    .is_some_and(|decl| decl.id == out.rows[owner].node.id)
            })
    },
    members: &[b"companion_object", b"object_declaration"],
    fields: Some(kotlin_fields),
    enum_scope: true,
    nested_callables: true,
    metadata: kotlin_metadata,
    skip_owner: Some(b"primary_constructor"),
    ..Rules::DEFAULT
};
