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
    /// `= Name(...)` or `= pkg.Name(...)`: constructs that type, a qualified
    /// one under its full dotted path (`ui.Other`), which only a declaration
    /// can resolve, never a type parameter.
    Constructor(String),
    /// `= fn(...)`, `= Type.fn(...)` or `= value.fn(...)`: exactly one call,
    /// whose result type is the called function's declared return type.
    Call {
        receiver: Option<String>,
        name: String,
    },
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
    /// A function-local `val`/`var` or a `when (val ...)` subject rather
    /// than a class member.
    pub(crate) local: bool,
    /// Start byte of the binding's `val`/`var`, which keys a local.
    pub(crate) binding: usize,
    /// A type parameter of the class (`ty` is its bound) rather than a value.
    pub(crate) type_parameter: bool,
    /// The class or object declaration itself: `name` is its name, `class`
    /// and `owner` its enclosing class (`usize::MAX` at the top level), and
    /// `binding` its own start byte, which its members' `class` names.
    pub(crate) class_decl: bool,
    /// An `inner` class, which sees its enclosing class's type parameters.
    pub(crate) inner: bool,
    /// A function declaration: `owner` is `fun NAME` and `binding` its start
    /// byte, which its own type parameters' `class` names.
    pub(crate) function_decl: bool,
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
    // `ui.Other` stays qualified: only a bare name can be a type parameter.
    let path: Vec<&str> = user
        .all_children()
        .into_iter()
        .filter(|c| c.ty() == b"type_identifier")
        .map(|c| text(c, src))
        .collect();
    (!path.is_empty()).then(|| path.join("."))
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
                    name: whole.split_whitespace().collect(),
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
                    Some(text(*c, src).split_whitespace().collect::<String>())
                }
                _ => None,
            });
            // `ui.Other()` constructs the qualified `ui.Other`.
            let last = name
                .as_deref()
                .map(|n| n.rsplit('.').next().unwrap().to_owned());
            match name {
                Some(name) if suffix && last.as_deref().is_some_and(capitalized) => {
                    Init::Constructor(name)
                }
                Some(path_name) if suffix => {
                    let name = path_name.rsplit('.').next().unwrap().to_owned();
                    // A receiver is one name, or a type path starting with an
                    // uppercase name (`ui.Factory` is not, `Outer.Factory` is);
                    // any other dotted value path is unknown.
                    let callee = text(children[0], src);
                    match callee.rsplit_once('.') {
                        None => Init::Call {
                            receiver: None,
                            name,
                        },
                        Some((r, _)) if !r.contains('.') => Init::Call {
                            receiver: Some(r.trim().to_owned()),
                            name,
                        },
                        Some((r, _)) if r.split('.').all(|p| capitalized(p.trim())) => Init::Call {
                            receiver: Some(r.rsplit('.').next().unwrap().trim().to_owned()),
                            name,
                        },
                        Some(_) => Init::Unknown,
                    }
                }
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

fn local(p: Node, src: &[u8]) -> Option<Member> {
    let kids = p.all_children();
    let binding = kids
        .iter()
        .find(|c| matches!(c.ty(), b"binding_pattern_kind" | b"val" | b"var"))?;
    let decl = kids.iter().find(|c| c.ty() == b"variable_declaration")?;
    let decl_kids = decl.all_children();
    let name = decl_kids.iter().find(|c| c.ty() == b"simple_identifier")?;
    let delegated = kids
        .iter()
        .any(|c| matches!(c.ty(), b"property_delegate" | b"getter"));
    let value = kids
        .iter()
        .position(|c| c.ty() == b"=")
        .and_then(|i| kids.get(i + 1).copied())
        .filter(|v| v.ty() != b")");
    Some(Member {
        class: usize::MAX,
        owner: String::new(),
        name: text(*name, src).to_owned(),
        lines: (line(src, p.start()), line(src, p.end())),
        private: false,
        property: false,
        ty: decl_kids.iter().find_map(|c| type_name(*c, src)),
        init: match (delegated, value) {
            (true, _) => Init::Unknown,
            (false, Some(v)) => init(v, src),
            (false, None) => Init::None,
        },
        local: true,
        binding: binding.start(),
        type_parameter: false,
        class_decl: false,
        inner: false,
        function_decl: false,
    })
}

// The type parameters of class `n` declared by its `type_parameters` or
// `type_constraints` node `part`.
fn type_parameters_of(n: Node, part: Node, owner: &str, src: &[u8], out: &mut Vec<Member>) {
    if part.ty() == b"type_parameters" {
        for t in part
            .all_children()
            .into_iter()
            .filter(|c| c.ty() == b"type_parameter")
        {
            let kids = t.all_children();
            let Some(name) = kids.iter().find(|c| c.ty() == b"type_identifier") else {
                continue;
            };
            out.push(Member {
                class: n.start(),
                owner: owner.to_owned(),
                name: text(*name, src).to_owned(),
                lines: (line(src, t.start()), line(src, t.end())),
                private: false,
                property: false,
                ty: kids.iter().find_map(|c| type_name(*c, src)),
                init: Init::None,
                local: false,
                binding: t.start(),
                type_parameter: true,
                class_decl: false,
                inner: false,
                function_decl: false,
            });
        }
        return;
    }
    // `where T : Bound` bounds a parameter declared above.
    for t in part
        .all_children()
        .into_iter()
        .filter(|c| c.ty() == b"type_constraint")
    {
        let kids = t.all_children();
        let (Some(name), Some(bound)) = (
            kids.iter().find(|c| c.ty() == b"type_identifier"),
            kids.iter().find_map(|c| type_name(*c, src)),
        ) else {
            continue;
        };
        let name = text(*name, src);
        if let Some(m) = out
            .iter_mut()
            .find(|m| m.type_parameter && m.class == n.start() && m.name == name)
        {
            m.ty.get_or_insert(bound);
        }
    }
}

// The masking that lets the rest of a file parse collapses a one-line
// `class Box<T : Bound>(` header to `class Box(`, keeping byte positions.
// For such classes, read the type parameters from the unmasked source's
// tree, parsed only when one is found.
fn unmasked_type_parameters(original: &[u8], classes: &[(usize, String)], out: &mut Vec<Member>) {
    if classes.is_empty() {
        return;
    }
    let mut parser = Parser::new(unsafe { tree_sitter_kotlin() });
    let Some(tree) = parser.parse(original) else {
        return;
    };
    let mut stack = vec![(unsafe { ts_tree_root_node(tree.0) }, 0usize)];
    while let Some((n, depth)) = stack.pop() {
        if depth > 64 {
            continue;
        }
        if n.ty() == b"class_declaration" {
            if let Some((_, owner)) = classes.iter().find(|(start, _)| *start == n.start()) {
                for part in n.all_children() {
                    if matches!(part.ty(), b"type_parameters" | b"type_constraints") {
                        type_parameters_of(n, part, owner, original, out);
                    }
                }
            }
        }
        for c in n.all_children() {
            stack.push((c, depth + 1));
        }
    }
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
    let original = src;
    let src = &masked[..];
    let mut out = Vec::new();
    let mut collapsed = Vec::new();
    let mut stack = vec![(root, 0usize, None::<(usize, String)>)];
    while let Some((n, depth, enclosing)) = stack.pop() {
        if depth > 64 {
            continue;
        }
        let mut inside = enclosing.clone();
        if n.ty() == b"function_declaration" {
            // A function's own type parameters, under owner `fun NAME`.
            let name = n
                .all_children()
                .into_iter()
                .find(|c| c.ty() == b"simple_identifier")
                .map_or_else(String::new, |c| text(c, src).to_owned());
            let owner = format!("fun {name}");
            out.push(Member {
                class: usize::MAX,
                owner: owner.clone(),
                name,
                lines: (line(src, n.start()), line(src, n.end())),
                private: private(n, src),
                property: false,
                ty: None,
                init: Init::None,
                local: false,
                binding: n.start(),
                type_parameter: false,
                class_decl: false,
                inner: false,
                function_decl: true,
            });
            for part in n.all_children() {
                if matches!(part.ty(), b"type_parameters" | b"type_constraints") {
                    type_parameters_of(n, part, &owner, src, &mut out);
                }
            }
        }
        if matches!(n.ty(), b"class_declaration" | b"object_declaration") {
            let owner = n
                .all_children()
                .into_iter()
                .find(|c| c.ty() == b"type_identifier")
                .map_or_else(String::new, |c| text(c, src).to_owned());
            let inner = n
                .all_children()
                .into_iter()
                .filter(|c| c.ty() == b"modifiers")
                .flat_map(|m| m.all_children())
                .any(|c| c.ty() == b"class_modifier" && text(c, src) == "inner");
            out.push(Member {
                class: enclosing.as_ref().map_or(usize::MAX, |e| e.0),
                owner: enclosing.as_ref().map_or_else(String::new, |e| e.1.clone()),
                name: owner.clone(),
                lines: (line(src, n.start()), line(src, n.end())),
                private: false,
                property: false,
                ty: None,
                init: Init::None,
                local: false,
                binding: n.start(),
                type_parameter: false,
                class_decl: true,
                inner,
                function_decl: false,
            });
            inside = Some((n.start(), owner.clone()));
            let name_end = n
                .all_children()
                .into_iter()
                .find(|c| c.ty() == b"type_identifier")
                .map(|c| c.end());
            let has_list = n
                .all_children()
                .into_iter()
                .any(|c| c.ty() == b"type_parameters");
            if let Some(end) = name_end.filter(|_| !has_list) {
                let rest = &original[end.min(original.len())..];
                let after = rest.iter().position(|b| !b.is_ascii_whitespace());
                if after.is_some_and(|i| rest[i] == b'<') {
                    collapsed.push((n.start(), owner.clone()));
                }
            }
            for part in n.all_children() {
                match part.ty() {
                    b"type_parameters" | b"type_constraints" => {
                        type_parameters_of(n, part, &owner, src, &mut out)
                    }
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
                                local: false,
                                binding: p.start(),
                                type_parameter: false,
                                class_decl: false,
                                inner: false,
                                function_decl: false,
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
                                local: false,
                                binding: p.start(),
                                type_parameter: false,
                                class_decl: false,
                                inner: false,
                                function_decl: false,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        // A function-local declaration, or a `when (val x = ...)` subject.
        if n.ty() == b"statements" || n.ty() == b"when_expression" {
            for p in n
                .all_children()
                .into_iter()
                .filter(|c| matches!(c.ty(), b"property_declaration" | b"when_subject"))
            {
                if let Some(m) = local(p, src) {
                    out.push(m);
                }
            }
        }
        for c in n.all_children() {
            stack.push((c, depth + 1, inside.clone()));
        }
    }
    unmasked_type_parameters(original, &collapsed, &mut out);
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

/// The type parameters a class named `owner` spanning `lines` declares, by
/// name, each with its bound (empty when it declares none).
pub(crate) fn type_parameters(
    members: &[Member],
    owner: &str,
    lines: (usize, usize),
    start: usize,
) -> std::collections::HashMap<String, String> {
    scope_type_parameters(members, None, Some((owner, lines, start)))
}

/// The declaration among `members` (filtered by `kind`) that a symbol
/// starting at byte `start` and spanning `lines` is: the one starting at that
/// byte, else the one spanning exactly those lines, else the innermost one
/// containing them. A nested declaration of the same name never stands in
/// for its enclosing one, nor the other way round.
pub(crate) fn declaration<'m>(
    members: &'m [Member],
    kind: impl Fn(&Member) -> bool,
    lines: (usize, usize),
    start: usize,
) -> Option<&'m Member> {
    let candidates = || members.iter().filter(|m| kind(m));
    candidates()
        .find(|m| m.binding == start)
        .or_else(|| candidates().find(|m| m.lines == lines))
        .or_else(|| {
            candidates()
                .filter(|m| m.lines.0 <= lines.0 && lines.1 <= m.lines.1)
                .max_by_key(|m| m.binding)
        })
}

/// The type parameters visible in a scope, by name with their bound (empty
/// when unbounded), innermost first: a function's own (`function` is its
/// name and lines), then those of its class (`class` is its name and lines),
/// then each enclosing class's for as long as the class is `inner`. A
/// nested class or object does not see an enclosing class's parameters.
pub(crate) fn scope_type_parameters(
    members: &[Member],
    function: Option<(&str, (usize, usize), usize)>,
    class: Option<(&str, (usize, usize), usize)>,
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let mut add = |declaring: &dyn Fn(&Member) -> bool| {
        for m in members.iter().filter(|m| m.type_parameter && declaring(m)) {
            out.entry(m.name.clone())
                .or_insert_with(|| m.ty.clone().unwrap_or_default());
        }
    };
    if let Some((name, lines, start)) = function {
        let owner = format!("fun {name}");
        if let Some(declaring) = declaration(
            members,
            |m| m.function_decl && m.owner == owner,
            lines,
            start,
        ) {
            let at = declaring.binding;
            add(&|m: &Member| m.owner == owner && m.class == at);
        }
    }
    let Some((name, lines, start)) = class else {
        return out;
    };
    let mut current = declaration(members, |m| m.class_decl && m.name == name, lines, start);
    for _ in 0..32 {
        let Some(decl) = current else {
            break;
        };
        let start = decl.binding;
        add(&|m: &Member| m.class == start);
        if !decl.inner {
            break;
        }
        current = members
            .iter()
            .find(|m| m.class_decl && m.binding == decl.class);
    }
    out
}

/// The type of a member under the fail-safe rule: a declared type, else
/// the class a constructor call builds, else the type of the value a bare
/// name refers to (a constructor parameter or property of the same class
/// first, the object of that name otherwise). Anything else is unknown: an
/// empty string, never a guess.
pub(crate) fn resolved_type(
    members: &[Member],
    member: &Member,
    call: &dyn Fn(Option<&str>, &str) -> String,
) -> String {
    resolve(members, member, call, &mut 8)
}

// One budget for every hop, so members that refer to or call through each
// other in a cycle end as unknown.
fn resolve(
    members: &[Member],
    member: &Member,
    call: &dyn Fn(Option<&str>, &str) -> String,
    budget: &mut usize,
) -> String {
    let mut current = member;
    loop {
        if *budget == 0 {
            return String::new();
        }
        *budget -= 1;
        if let Some(ty) = &current.ty {
            return ty.clone();
        }
        let same = |name: &str, current: &Member| {
            members.iter().find(|m| {
                m.class == current.class
                    && m.name == name
                    && !m.type_parameter
                    && !m.class_decl
                    && !std::ptr::eq(*m, current)
            })
        };
        match &current.init {
            Init::Constructor(name) => return name.clone(),
            // `make()` invoking a constructor parameter or property named
            // `make` is no factory call: its result is unknown.
            Init::Call {
                receiver: None,
                name,
            } if same(name, current).is_some() => {
                return String::new();
            }
            Init::Call { receiver, name } => {
                // A receiver is a member of the same class first, a type of
                // that name otherwise; a lowercase name that is neither is
                // a value of unknown type.
                let owner = match receiver {
                    None => None,
                    Some(r) => match same(r, current) {
                        Some(value) => Some(resolve(members, value, call, budget)),
                        None if capitalized(r) => Some(r.clone()),
                        None => return String::new(),
                    },
                };
                if owner.as_deref() == Some("") {
                    return String::new();
                }
                return call(owner.as_deref(), name);
            }
            Init::Reference { name, qualified } => {
                match (!qualified).then(|| same(name, current)).flatten() {
                    Some(next) => current = next,
                    None => return name.clone(),
                }
            }
            Init::None | Init::Unknown => return String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_modifiers_types_and_initializers() {
        let src = b"open class Base(\n    private\n    val Hidden: Other,\n    protected val Fallback: Other,\n    Plain: Fallback\n) {\n    @Volatile private\n    var Body: Other = Other()\n    val Alias = Plain\n    val Obj = ui.Fallback\n    val Lazy by lazy { Other() }\n    val Getter get() = Other()\n    val Called = make()\n}\n";
        let members = members("A.kt", src).unwrap();
        let none = |_: Option<&str>, _: &str| String::new();
        let get = |name: &str| members.iter().find(|m| m.name == name).unwrap();
        assert!(get("Hidden").private && get("Hidden").property);
        assert!(!get("Fallback").private);
        assert!(!get("Plain").property);
        assert!(get("Body").private, "modifiers on the line before the name");
        assert_eq!(get("Body").lines, (7, 8));
        assert_eq!(resolved_type(&members, get("Body"), &none), "Other");
        // A bare name is the constructor parameter of that name first.
        assert_eq!(resolved_type(&members, get("Alias"), &none), "Fallback");
        // A qualified reference keeps its path, resolved to one declaration later.
        assert_eq!(resolved_type(&members, get("Obj"), &none), "ui.Fallback");
        for unknown in ["Lazy", "Getter", "Called"] {
            assert_eq!(
                resolved_type(&members, get(unknown), &none),
                "",
                "{unknown}"
            );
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
        let none = |_: Option<&str>, _: &str| String::new();
        let b = find(&members, "B", "Fallback", (1, 3)).unwrap();
        assert_eq!(resolved_type(&members, b, &none), "Third");
        let e = find(&members, "E", "Fallback", (4, 4)).unwrap();
        assert_eq!(resolved_type(&members, e, &none), "Other");
    }

    #[test]
    fn members_that_call_through_each_other_end_unknown() {
        let src = b"class C { val A = B.f(); val B = A.g(); val D = D.h(); fun m() = A.g() }\nclass E { val X = a.b.make(); val Y = Outer.Inner.make() }\n";
        let members = members("A.kt", src).unwrap();
        let typed = |_: Option<&str>, n: &str| format!("T{n}");
        let get = |name: &str| members.iter().find(|m| m.name == name).unwrap();
        // The cycle is cut by the budget instead of overflowing the stack.
        assert_eq!(resolved_type(&members, get("A"), &typed), "");
        assert_eq!(resolved_type(&members, get("D"), &typed), "Th");
        assert_eq!(get("X").init, Init::Unknown);
        assert_eq!(
            get("Y").init,
            Init::Call {
                receiver: Some("Inner".into()),
                name: "make".into()
            }
        );
    }

    #[test]
    fn class_type_parameters_and_their_bounds_come_from_the_tree() {
        let src = b"class Box<in A : Other, B, C>(val x: Int) where C : Third {\n    val A = 1\n}\nclass Shelf<Fallback> { fun take(): Fallback = error(\"\") }\n";
        let members = members("A.kt", src).unwrap();
        let boxed = type_parameters(&members, "Box", (1, 3), usize::MAX);
        assert_eq!(boxed.get("A").map(String::as_str), Some("Other"));
        assert_eq!(boxed.get("B").map(String::as_str), Some(""));
        assert_eq!(
            boxed.get("C").map(String::as_str),
            Some("Third"),
            "where clause"
        );
        let shelf = type_parameters(&members, "Shelf", (4, 4), usize::MAX);
        assert_eq!(shelf.get("Fallback").map(String::as_str), Some(""));
        assert!(!shelf.contains_key("A"), "another class's");
        // A property named like a type parameter is still the property.
        let none = |_: Option<&str>, _: &str| String::new();
        let a = find(&members, "Box", "A", (2, 2)).unwrap();
        assert_eq!(resolved_type(&members, a, &none), "");
    }

    #[test]
    fn scope_walks_function_class_and_inner_enclosing_classes() {
        let src = b"class Outer<A : Other, B> {\n    inner class In {\n        fun <B : Third> f() = 1\n    }\n    class Nested {\n        fun g() = 1\n    }\n}\n";
        let members = members("A.kt", src).unwrap();
        let inner = scope_type_parameters(
            &members,
            Some(("f", (3, 3), usize::MAX)),
            Some(("In", (2, 4), usize::MAX)),
        );
        assert_eq!(
            inner.get("A").map(String::as_str),
            Some("Other"),
            "outer's, seen by inner"
        );
        assert_eq!(
            inner.get("B").map(String::as_str),
            Some("Third"),
            "the function's first"
        );
        let nested = scope_type_parameters(
            &members,
            Some(("g", (6, 6), usize::MAX)),
            Some(("Nested", (5, 7), usize::MAX)),
        );
        assert!(
            nested.is_empty(),
            "a nested class does not see the outer's: {nested:?}"
        );
    }
}
