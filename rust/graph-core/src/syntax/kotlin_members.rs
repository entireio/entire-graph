//! Kotlin class members read from the syntax tree: constructor parameters
//! (with or without `val`/`var`) and body properties, with their own
//! modifiers wherever they sit, their declared type and the kind of their
//! initializer. Receiver resolution reads these to type a property whose
//! name also spells a type, and to know which inherited properties are
//! visible.
use super::*;

/// What a member's initializer is, as far as its type goes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Init {
    /// No initializer: the declared type, if any, is all there is.
    None,
    /// `= Name(...)` or `= pkg.Name(...)`: constructs `Name`.
    Constructor(String),
    /// `= Name`: a value or object of that name, resolved through the
    /// class's own members first. `qualified` marks `pkg.Name`, which can
    /// only be the object.
    Reference { name: String, qualified: bool },
    /// Anything else: a call result, a chained expression, a delegate or a
    /// getter. Its type is unknown.
    Unknown,
}

#[derive(Clone, Debug)]
pub(crate) struct Member {
    /// Start byte of the declaring class or object, which scopes the member.
    pub(crate) class: usize,
    /// The name that class or object declares.
    pub(crate) owner: String,
    pub(crate) name: String,
    /// One-based lines the declaration spans, modifiers included.
    pub(crate) lines: (usize, usize),
    pub(crate) private: bool,
    /// Whether the member is a property (a body property or a constructor
    /// `val`/`var`) rather than a plain constructor parameter.
    pub(crate) property: bool,
    /// The declared type's name, without type arguments or nullability.
    pub(crate) ty: Option<String>,
    pub(crate) init: Init,
}

fn text(n: Node, src: &[u8]) -> &str {
    std::str::from_utf8(&src[n.start()..n.end()]).unwrap_or("")
}

fn type_name(n: Node, src: &[u8]) -> Option<String> {
    // `user_type` is `A.B<T>`; `nullable_type` wraps it. Function types
    // have no name.
    let user = match n.ty() {
        b"user_type" => n,
        b"nullable_type" => n
            .all_children()
            .into_iter()
            .find(|c| c.ty() == b"user_type")?,
        _ => return None,
    };
    let last = user
        .all_children()
        .into_iter()
        .filter(|c| c.ty() == b"type_identifier")
        .last()?;
    Some(text(last, src).to_owned())
}

fn private(n: Node, src: &[u8]) -> bool {
    n.all_children()
        .into_iter()
        .filter(|c| c.ty() == b"modifiers")
        .flat_map(|m| m.all_children())
        .any(|c| c.ty() == b"visibility_modifier" && text(c, src) == "private")
}

fn capitalized(s: &str) -> bool {
    s.starts_with(char::is_uppercase)
}

// A dotted path of plain identifiers, such as `ui.Fallback`.
fn path(s: &str) -> bool {
    s.split('.').all(|p| {
        let p = p.trim();
        !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

fn init(n: Node, src: &[u8]) -> Init {
    match n.ty() {
        b"simple_identifier" => Init::Reference {
            name: text(n, src).to_owned(),
            qualified: false,
        },
        b"navigation_expression" => {
            let whole = text(n, src);
            match whole.rsplit('.').next().map(str::trim) {
                Some(last) if path(whole) && capitalized(last) => Init::Reference {
                    name: last.to_owned(),
                    qualified: true,
                },
                _ => Init::Unknown,
            }
        }
        b"call_expression" => {
            let children = n.all_children();
            let suffix = children.iter().any(|c| c.ty() == b"call_suffix");
            let name = children.first().and_then(|c| match c.ty() {
                b"simple_identifier" => Some(text(*c, src).to_owned()),
                b"navigation_expression" if path(text(*c, src)) => {
                    Some(text(*c, src).rsplit('.').next().unwrap().trim().to_owned())
                }
                _ => None,
            });
            match name {
                Some(name) if suffix && capitalized(&name) => Init::Constructor(name),
                _ => Init::Unknown,
            }
        }
        _ => Init::Unknown,
    }
}

fn line(src: &[u8], byte: usize) -> usize {
    1 + src[..byte.min(src.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
}

/// Every class member of a Kotlin file, in source order, or `None` when the
/// file cannot be parsed: no members is then not known.
pub(crate) fn members(path: &str, src: &[u8]) -> Option<Vec<Member>> {
    let mut masked = mask::kotlin(src, path.ends_with(".kts"));
    let mut parser = Parser::new(unsafe { tree_sitter_kotlin() });
    let mut tree = parser.parse(&masked)?;
    for _ in 0..4 {
        if !mask::kotlin_lost(unsafe { ts_tree_root_node(tree.0) }, &mut masked) {
            break;
        }
        tree = parser.parse(&masked)?;
    }
    let root = unsafe { ts_tree_root_node(tree.0) };
    let src = &masked[..];
    let mut out = Vec::new();
    let mut stack = vec![(root, 0usize)];
    while let Some((n, depth)) = stack.pop() {
        if depth > 64 {
            continue;
        }
        if matches!(n.ty(), b"class_declaration" | b"object_declaration") {
            let owner = n
                .all_children()
                .into_iter()
                .find(|c| c.ty() == b"type_identifier")
                .map_or_else(String::new, |c| text(c, src).to_owned());
            for part in n.all_children() {
                match part.ty() {
                    b"primary_constructor" => {
                        for p in part
                            .all_children()
                            .into_iter()
                            .filter(|c| c.ty() == b"class_parameter")
                        {
                            let kids = p.all_children();
                            let Some(name) = kids.iter().find(|c| c.ty() == b"simple_identifier")
                            else {
                                continue;
                            };
                            out.push(Member {
                                class: n.start(),
                                owner: owner.clone(),
                                name: text(*name, src).to_owned(),
                                lines: (line(src, p.start()), line(src, p.end())),
                                private: private(p, src),
                                property: kids.iter().any(|c| c.ty() == b"binding_pattern_kind"),
                                ty: kids.iter().find_map(|c| type_name(*c, src)),
                                init: Init::None,
                            });
                        }
                    }
                    b"class_body" | b"enum_class_body" => {
                        for p in part
                            .all_children()
                            .into_iter()
                            .filter(|c| c.ty() == b"property_declaration")
                        {
                            let kids = p.all_children();
                            let Some(decl) =
                                kids.iter().find(|c| c.ty() == b"variable_declaration")
                            else {
                                continue;
                            };
                            let decl_kids = decl.all_children();
                            let Some(name) =
                                decl_kids.iter().find(|c| c.ty() == b"simple_identifier")
                            else {
                                continue;
                            };
                            let delegated = kids
                                .iter()
                                .any(|c| matches!(c.ty(), b"property_delegate" | b"getter"));
                            // The initializer is the expression after `=`.
                            let value = kids
                                .iter()
                                .position(|c| c.ty() == b"=")
                                .and_then(|i| kids.get(i + 1).copied());
                            out.push(Member {
                                class: n.start(),
                                owner: owner.clone(),
                                name: text(*name, src).to_owned(),
                                lines: (line(src, p.start()), line(src, p.end())),
                                private: private(p, src),
                                property: true,
                                ty: decl_kids.iter().find_map(|c| type_name(*c, src)),
                                init: match (delegated, value) {
                                    (true, _) => Init::Unknown,
                                    (false, Some(v)) => init(v, src),
                                    (false, None) => Init::None,
                                },
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        for c in n.all_children() {
            stack.push((c, depth + 1));
        }
    }
    out.sort_by_key(|m| (m.lines.0, m.class));
    Some(out)
}

/// The property among `members` that a field symbol of that name, declared
/// by a class named `owner` and spanning `lines`, is: same owner, and their
/// spans overlap (a constructor property's symbol can start at its class
/// header). Two candidates leave it unknown.
pub(crate) fn find<'m>(
    members: &'m [Member],
    owner: &str,
    name: &str,
    lines: (usize, usize),
) -> Option<&'m Member> {
    let mut found = members.iter().filter(|m| {
        m.property
            && m.owner == owner
            && m.name == name
            && m.lines.0 <= lines.1
            && lines.0 <= m.lines.1
    });
    match (found.next(), found.next()) {
        (Some(m), None) => Some(m),
        _ => None,
    }
}

/// The type of a member under the fail-safe rule: a declared type, else
/// the class a constructor call builds, else the type of the value a bare
/// name refers to (a constructor parameter or property of the same class
/// first, the object of that name otherwise). Anything else is unknown: an
/// empty string, never a guess.
pub(crate) fn resolved_type(members: &[Member], member: &Member) -> String {
    let mut current = member;
    for _ in 0..8 {
        if let Some(ty) = &current.ty {
            return ty.clone();
        }
        match &current.init {
            Init::Constructor(name) => return name.clone(),
            Init::Reference { name, qualified } => {
                let local = (!qualified)
                    .then(|| {
                        members.iter().find(|m| {
                            m.class == current.class
                                && m.name == *name
                                && !std::ptr::eq(*m, current)
                        })
                    })
                    .flatten();
                match local {
                    Some(next) => current = next,
                    None => return name.clone(),
                }
            }
            Init::None | Init::Unknown => return String::new(),
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_modifiers_types_and_initializers() {
        let src = b"open class Base(\n    private\n    val Hidden: Other,\n    protected val Fallback: Other,\n    Plain: Fallback\n) {\n    @Volatile private\n    var Body: Other = Other()\n    val Alias = Plain\n    val Obj = ui.Fallback\n    val Lazy by lazy { Other() }\n    val Getter get() = Other()\n    val Called = make()\n}\n";
        let members = members("A.kt", src).unwrap();
        let get = |name: &str| members.iter().find(|m| m.name == name).unwrap();
        assert!(get("Hidden").private && get("Hidden").property);
        assert!(!get("Fallback").private);
        assert!(!get("Plain").property);
        assert!(get("Body").private, "modifiers on the line before the name");
        assert_eq!(get("Body").lines, (7, 8));
        assert_eq!(resolved_type(&members, get("Body")), "Other");
        // A bare name is the constructor parameter of that name first.
        assert_eq!(resolved_type(&members, get("Alias")), "Fallback");
        assert_eq!(resolved_type(&members, get("Obj")), "Fallback");
        for unknown in ["Lazy", "Getter", "Called"] {
            assert_eq!(resolved_type(&members, get(unknown)), "", "{unknown}");
        }
        let found = |owner: &str, name: &str, lines| find(&members, owner, name, lines);
        assert_eq!(
            found("Base", "Body", (7, 8)).map(|m| &m.name[..]),
            Some("Body")
        );
        assert_eq!(
            found("Base", "Hidden", (1, 3)).map(|m| &m.name[..]),
            Some("Hidden")
        );
        assert!(found("Other", "Body", (7, 8)).is_none(), "another owner");
        assert!(found("Base", "Plain", (5, 5)).is_none(), "not a property");
    }

    #[test]
    fn one_line_classes_and_enum_bodies_keep_their_owner() {
        let src = b"class A(val Fallback: Other); class B(val Fallback: Third) {\n    fun f() = 1\n}\nenum class E { ONE; val Fallback: Other = Other() }\n";
        let members = members("A.kt", src).unwrap();
        let b = find(&members, "B", "Fallback", (1, 3)).unwrap();
        assert_eq!(resolved_type(&members, b), "Third");
        let e = find(&members, "E", "Fallback", (4, 4)).unwrap();
        assert_eq!(resolved_type(&members, e), "Other");
    }
}
