use super::*;

// The names a C# variable declaration declares, each from its name.
pub(super) fn csharp_declarators(v: Node, bind: &mut dyn FnMut(Node, Level, usize)) {
    for d in v.children() {
        if d.ty() == b"variable_declarator" {
            if let Some(name) = d
                .field(b"name")
                .or_else(|| d.children().into_iter().find(|c| c.ty() == b"identifier"))
            {
                bind(name, Level::Block, name.start());
            }
        }
    }
}
