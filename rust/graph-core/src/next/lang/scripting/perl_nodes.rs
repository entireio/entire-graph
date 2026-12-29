use super::*;

pub(in crate::syntax) struct Perl;
impl Rules for Perl {
    const METHODS: bool = false;
    const SIBLING_SCOPES: bool = true;
    fn kind(n: Node, _: bool, _: bool) -> Option<Kind> {
        match n.ty() {
            b"package_statement" => Some(Kind::Module),
            b"subroutine_declaration_statement" => Some(Kind::Function),
            _ => None,
        }
    }
    // A semicolon package governs subsequent siblings. A braced package
    // owns only its children and leaves the following siblings untouched.
    fn sibling(child: Node, src: &[u8]) -> Option<&[u8]> {
        if child.ty() == b"package_statement" && child.text(src).ends_with(b";") {
            return child.field(b"name").map(|name| name.text(src));
        }
        None
    }
}
