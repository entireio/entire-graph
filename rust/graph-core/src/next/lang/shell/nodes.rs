use super::*;

pub(in crate::syntax) struct Bash;
impl Rules for Bash {
    fn kind(n: Node, _: bool, _: bool) -> Option<Kind> {
        (n.ty() == b"function_definition").then_some(Kind::Function)
    }
}
