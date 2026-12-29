use super::*;

pub(in crate::syntax) struct ObjectiveC;
impl Rules for ObjectiveC {
    fn kind(n: Node, scoped: bool, _: bool) -> Option<Kind> {
        match n.ty() {
            b"function_definition" => Some(Kind::Function),
            b"class_interface" | b"class_implementation" => Some(Kind::Class),
            b"protocol_declaration" => Some(Kind::Interface),
            b"method_definition" => Some(Kind::Method),
            b"type_definition" => Some(Kind::Type),
            b"struct_specifier" if n.field(b"body").is_some() => Some(Kind::Struct),
            b"enum_specifier" if n.field(b"body").is_some() => Some(Kind::Enum),
            b"field_declaration" if scoped => Some(Kind::Field),
            _ => None,
        }
    }
    fn name<'a>(n: Node, children: &[Node], src: &'a [u8]) -> Cow<'a, [u8]> {
        let name = match n.ty() {
            // An Objective-C method is named by its full selector.
            b"method_definition" => {
                return std::borrow::Cow::Owned(objc::method_selector(n, src));
            }
            b"function_definition" => n
                .field(b"declarator")
                .map_or(&b""[..], |d| d.first_name(src, LIMIT)),
            // Objective-C typedefs are named by their last declarator.
            // Walking the entire node would pick the source type or an
            // anonymous aggregate's first member instead.
            b"type_definition" => children
                .iter()
                .rev()
                .find(|c| c.ty() == b"type_identifier" || c.ty().ends_with(b"declarator"))
                .map_or_else(|| n.name(src, LIMIT), |c| c.first_name(src, LIMIT)),
            // An Objective-C class, implementation or protocol is named
            // by its own identifier. A leading __attribute__((...)) is
            // part of the node and must not lend its argument as a name.
            b"class_interface" | b"class_implementation" | b"protocol_declaration" => children
                .iter()
                .find(|c| c.ty() == b"identifier")
                .map_or(&b""[..], |c| trim(c.text(src))),
            b"struct_specifier" | b"enum_specifier" => n
                .field(b"name")
                .map_or(&b""[..], |name| trim(name.text(src))),
            _ => n.name(src, LIMIT),
        };
        Cow::Borrowed(name)
    }
}
