//! Shared declaration rules for shell, Python, and Rust. A YAML input
//! contributes walk-depth and grammar diagnostics only.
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

pub(super) fn walk(root: Node, src: &[u8], lang: Language) -> Declarations {
    let mut out = Declarations::default();
    let mut scopes = Vec::<Vec<u8>>::new();
    let mut stack = vec![(root, 0, None::<usize>, false, false, false)];
    while let Some((n, depth, mut scope, mut callable, mut local, overload)) = stack.pop() {
        if depth >= LIMIT {
            out.exceeded = true;
            continue;
        }
        let children = n.children();
        // A simple module assignment with a PEP 8 constant name. Keep
        // destructuring, class attributes and function locals out of scope.
        if lang == Language::Python
            && depth == 2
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
        let kind = match n.ty() {
            b"function_definition" if !overload => Some(Kind::Function),
            b"function_item" | b"function_signature_item" => Some(Kind::Function),
            b"class_definition" | b"class" | b"class_interface" | b"class_implementation" => {
                Some(Kind::Class)
            }
            b"module" if lang == Language::Ruby => Some(Kind::Module),
            b"package_statement" if lang == Language::Perl => Some(Kind::Module),
            b"subroutine_declaration_statement" | b"singleton_method" | b"method" => {
                Some(Kind::Function)
            }
            b"protocol_declaration" => Some(Kind::Interface),
            b"method_definition" => Some(Kind::Method),
            b"type_definition" => Some(Kind::Type),
            b"struct_specifier" if n.field(b"body").is_some() => Some(Kind::Struct),
            b"enum_specifier" if n.field(b"body").is_some() => Some(Kind::Enum),
            b"struct_item" => Some(Kind::Struct),
            b"enum_item" => Some(Kind::Enum),
            b"union_item" if lang == Language::Rust => Some(Kind::Type),
            b"trait_item" => Some(Kind::Trait),
            b"field_declaration" if scope.is_some() => Some(Kind::Field),
            _ => None,
        };
        if let Some(mut kind) = kind {
            let selector;
            let name = match n.ty() {
                // An Objective-C method is named by its full selector.
                b"method_definition" if lang == Language::ObjectiveC => {
                    selector = objc::method_selector(n, src);
                    &selector[..]
                }
                b"method_definition" => children
                    .iter()
                    .find(|c| c.ty() == b"identifier")
                    .map_or(&b""[..], |c| trim(c.text(src))),
                b"function_definition" if lang == Language::ObjectiveC => n
                    .field(b"declarator")
                    .map_or(&b""[..], |d| d.first_name(src, LIMIT)),
                // Objective-C typedefs are named by their last declarator.
                // Walking the entire node would pick the source type or an
                // anonymous aggregate's first member instead.
                b"type_definition" if lang == Language::ObjectiveC => children
                    .iter()
                    .rev()
                    .find(|c| c.ty() == b"type_identifier" || c.ty().ends_with(b"declarator"))
                    .map_or_else(|| n.name(src, LIMIT), |c| c.first_name(src, LIMIT)),
                // An Objective-C class, implementation or protocol is named
                // by its own identifier. A leading __attribute__((...)) is
                // part of the node and must not lend its argument as a name.
                b"class_interface" | b"class_implementation" | b"protocol_declaration"
                    if lang == Language::ObjectiveC =>
                {
                    children
                        .iter()
                        .find(|c| c.ty() == b"identifier")
                        .map_or(&b""[..], |c| trim(c.text(src)))
                }
                b"struct_specifier" | b"enum_specifier" if lang == Language::ObjectiveC => n
                    .field(b"name")
                    .map_or(&b""[..], |name| trim(name.text(src))),
                _ => n.name(src, LIMIT),
            };
            if !name.is_empty() {
                let is_fn = matches!(kind, Kind::Function | Kind::Method);
                let flags = if is_fn && local { LOCAL } else { 0 };
                if is_fn && scope.is_some() && !callable && lang != Language::Perl {
                    kind = Kind::Method
                }
                // A Python class body binds nested classes alongside methods.
                // A class inside a method starts its own local scope instead.
                let nested_class = lang == Language::Python && kind == Kind::Class && !callable;
                let full = if let Some(owner) =
                    scope.filter(|_| is_fn || kind == Kind::Field || nested_class)
                {
                    [scopes[owner].as_slice(), b".", name].concat()
                } else {
                    name.to_vec()
                };
                let id = out.emit(n, kind, None, &full, flags);
                out.rows[id].unqualified = name.len();
                if matches!(
                    kind,
                    Kind::Class
                        | Kind::Struct
                        | Kind::Trait
                        | Kind::Module
                        | Kind::Type
                        | Kind::Interface
                ) {
                    scope = Some(scopes.len());
                    scopes.push(full);
                    callable = false;
                } else if is_fn {
                    local = true;
                    if matches!(lang, Language::Python | Language::Rust) && scope.is_some() {
                        // Keep the callable name for descendants without borrowing
                        // the resizable output buffer.
                        scope = Some(scopes.len());
                        scopes.push(full);
                        callable = true;
                    }
                }
            }
        }
        if n.ty() == b"impl_item" {
            if let Some(ty) = impl_type(n, src) {
                scope = Some(scopes.len());
                scopes.push(ty.to_vec());
                callable = false;
            }
        }
        // A semicolon package declaration governs subsequent siblings up
        // to the next package or the end of this lexical block. A braced
        // package only owns its own children and does not change siblings.
        if lang == Language::Perl && children.iter().any(|c| c.ty() == b"package_statement") {
            let begin = stack.len();
            for child in children {
                stack.push((child, depth + 1, scope, callable, local, false));
                if child.ty() == b"package_statement" && child.text(src).ends_with(b";") {
                    if let Some(name) = child.field(b"name") {
                        scope = Some(scopes.len());
                        scopes.push(name.text(src).to_vec());
                    }
                }
            }
            stack[begin..].reverse();
            continue;
        }
        let overload = n.ty() == b"decorated_definition" && overloaded(&children, src);
        stack.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, depth + 1, scope, callable, local, overload)),
        );
    }
    out
}
