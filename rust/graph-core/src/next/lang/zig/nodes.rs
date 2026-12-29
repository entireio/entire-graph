use super::*;
use Kind::*;

fn zig(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        b"struct_declaration" | b"struct_definition" | b"enum_declaration" => return None,
        b"variable_declaration" => {
            let kind = n.children().into_iter().find_map(|c| match c.ty() {
                b"struct_declaration" => Some(Struct),
                b"enum_declaration" => Some(Enum),
                b"union_declaration" => Some(Type),
                _ => None,
            })?;
            return Some((kind, n.child(b"identifier")?.text(src)));
        }
        _ => declaration(n, src, _local),
    }
}

pub(in crate::syntax) const ZIG: Rules = Rules {
    declare: zig,
    ..Rules::DEFAULT
};
