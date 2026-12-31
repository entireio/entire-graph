use super::*;
fn overloaded(children: &[Node], src: &[u8]) -> bool {
    children.iter().filter(|n| n.ty() == b"decorator").any(|n| {
        let name = trim(n.text(src));
        let name = trim(name.strip_prefix(b"@").unwrap_or(name));
        let first = name
            .split(|b| matches!(b, b'(' | b'\t' | b' '))
            .next()
            .unwrap_or_default();
        first.rsplit(|&b| b == b'.').next() == Some(&b"overload"[..])
    })
}

pub(in crate::syntax) struct Python;
impl Rules for Python {
    const NESTED: bool = true;
    const NESTED_CLASSES: bool = true;
    fn kind(n: Node, _: bool, overload: bool) -> Option<Kind> {
        match n.ty() {
            b"function_definition" if !overload => Some(Kind::Function),
            b"class_definition" => Some(Kind::Class),
            _ => None,
        }
    }
    fn overload(n: Node, children: &[Node], src: &[u8]) -> bool {
        n.ty() == b"decorated_definition" && overloaded(children, src)
    }
    fn extra(n: Node, src: &[u8], depth: u32, out: &mut Declarations) {
        // A simple module assignment with a PEP 8 constant name. Keep
        // destructuring, class attributes and function locals out of scope.
        if depth == 2
            && n.ty() == b"assignment"
            // A factory or TypeVar call is executable module code.
            && n.field(b"right").is_some_and(|rhs| rhs.ty() != b"call")
        {
            if let Some(lhs) = n.field(b"left").filter(|n| n.ty() == b"identifier") {
                let name = lhs.text(src);
                if name.iter().any(u8::is_ascii_uppercase)
                    && !name.iter().any(u8::is_ascii_lowercase)
                {
                    out.emit(n, Kind::Variable, None, name, 0);
                }
            }
        }
    }
}
