use super::*;

pub(in crate::syntax) struct Ruby;
impl Rules for Ruby {
    fn kind(n: Node, _: bool, _: bool) -> Option<Kind> {
        match n.ty() {
            b"module" => Some(Kind::Module),
            b"class" => Some(Kind::Class),
            b"singleton_method" | b"method" => Some(Kind::Function),
            _ => None,
        }
    }
}
