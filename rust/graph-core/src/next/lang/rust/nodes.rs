use super::*;
fn impl_type(n: Node, src: &[u8]) -> Option<&[u8]> {
    let mut stack = vec![n.field(b"type")?];
    while let Some(node) = stack.pop() {
        if node.ty() == b"type_identifier" {
            return Some(trim(node.text(src)));
        }
        stack.extend(node.children().into_iter().rev());
    }
    None
}

pub(in crate::syntax) struct Rust;
impl Rules for Rust {
    const NESTED: bool = true;
    fn kind(n: Node, scoped: bool, _: bool) -> Option<Kind> {
        match n.ty() {
            b"function_item" | b"function_signature_item" => Some(Kind::Function),
            b"struct_item" => Some(Kind::Struct),
            b"enum_item" => Some(Kind::Enum),
            b"union_item" => Some(Kind::Type),
            b"trait_item" => Some(Kind::Trait),
            b"field_declaration" if scoped => Some(Kind::Field),
            _ => None,
        }
    }
    fn owner(n: Node, src: &[u8]) -> Option<&[u8]> {
        if n.ty() != b"impl_item" {
            return None;
        }
        impl_type(n, src)
    }
}
