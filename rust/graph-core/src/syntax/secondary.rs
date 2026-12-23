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

const TEST_ONLY: u32 = 8;
const TEST_ENTRY: u32 = 16;

pub(super) fn test_role(flags: u32) -> Option<TestRole> {
    if flags & TEST_ENTRY != 0 {
        Some(TestRole::Entry)
    } else if flags & TEST_ONLY != 0 {
        Some(TestRole::Helper)
    } else {
        None
    }
}

// Rust outer attributes are siblings of the item they decorate. Read only
// the contiguous attributes and comments directly before a declaration.
// A nested declaration inherits the test-only scope, never the entry point.
fn rust_test_flags(item: Node, previous: &[Node], src: &[u8], inherited: u32) -> u32 {
    let mut flags = inherited & TEST_ONLY;
    if !item.ty().ends_with(b"_item") || item.ty() == b"attribute_item" {
        return flags;
    }
    for sibling in previous.iter().rev() {
        match sibling.ty() {
            b"line_comment" | b"block_comment" => continue,
            b"attribute_item" => {
                let attr: Vec<_> = sibling
                    .text(src)
                    .iter()
                    .copied()
                    .filter(|b| !b.is_ascii_whitespace())
                    .collect();
                match attr.as_slice() {
                    b"#[test]" if item.ty() == b"function_item" => return TEST_ONLY | TEST_ENTRY,
                    b"#[cfg(test)]" => flags |= TEST_ONLY,
                    _ => {}
                }
            }
            _ => break,
        }
    }
    flags
}

pub(super) fn walk(root: Node, src: &[u8], lang: Language) -> Declarations {
    let mut out = Declarations::default();
    let mut scopes = Vec::<Vec<u8>>::new();
    let mut stack = vec![(root, 0, None::<usize>, false, false, false, 0)];
    while let Some((n, depth, mut scope, mut callable, mut local, overload, test_flags)) =
        stack.pop()
    {
        if depth >= LIMIT {
            out.exceeded = true;
            continue;
        }
        let children = n.children();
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
            b"trait_item" => Some(Kind::Trait),
            // A typedef name can precede multiple fields or a function pointer.
            // Emit each declarator instead of mistaking the type for the field.
            b"field_declaration" if lang == Language::ObjectiveC => {
                if let Some(owner) = scope {
                    for d in c_family::declarators(n) {
                        let name = d.first_name(src, LIMIT);
                        if !name.is_empty() {
                            let full = [scopes[owner].as_slice(), b".", name].concat();
                            let id = out.emit(n, Kind::Field, None, &full, 0);
                            out.rows[id].unqualified = name.len();
                        }
                    }
                }
                None
            }
            b"field_declaration" if scope.is_some() => Some(Kind::Field),
            _ => None,
        };
        if let Some(mut kind) = kind {
            let name = match n.ty() {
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
                b"struct_specifier" | b"enum_specifier" if lang == Language::ObjectiveC => n
                    .field(b"name")
                    .map_or(&b""[..], |name| trim(name.text(src))),
                _ => n.name(src, LIMIT),
            };
            if !name.is_empty() {
                let is_fn = matches!(kind, Kind::Function | Kind::Method);
                let flags = test_flags | if is_fn && local { LOCAL } else { 0 };
                if is_fn && scope.is_some() && !callable && lang != Language::Perl {
                    kind = Kind::Method
                }
                let full = if let Some(owner) = scope.filter(|_| is_fn || kind == Kind::Field) {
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
                    scopes.push(name.to_vec());
                    callable = false;
                }
                if is_fn {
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
        let overload = n.ty() == b"decorated_definition" && overloaded(&children, src);
        for (i, &child) in children.iter().enumerate().rev() {
            let flags = if lang == Language::Rust {
                rust_test_flags(child, &children[..i], src, test_flags)
            } else {
                0
            };
            stack.push((child, depth + 1, scope, callable, local, overload, flags));
        }
    }
    out
}
