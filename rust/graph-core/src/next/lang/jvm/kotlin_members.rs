//! Kotlin declarations read from the syntax tree. Class members:
//! constructor parameters (with or without `val`/`var`) and body
//! properties, with their own modifiers wherever they sit, their declared
//! type and the kind of their initializer. Class, object and function
//! declarations with the type parameters each lists. And the names a
//! function body binds (parameters, locals, destructured names, lambda
//! parameters, loop variables, caught exceptions, `when` subjects and local
//! functions), each with the bytes the tree scopes it to. Receiver
//! resolution reads these to type a binding whose name also spells a type,
//! to know which inherited properties are visible, and to know which type
//! parameters a declaration sees.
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
    /// The bytes of the declaration's syntax node, modifiers included.
    pub(crate) range: (usize, usize),
    pub(crate) private: bool,
    /// Whether the member is a property (a body property or a constructor
    /// `val`/`var`) rather than a plain constructor parameter.
    pub(crate) property: bool,
    /// The declared type's name, without type arguments or nullability.
    pub(crate) ty: Option<String>,
    pub(crate) init: Init,
    /// Start byte of the declaration's syntax node.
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

/// What declares a name inside a function body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Parameter,
    Local,
    /// One name of a `val (a, b) = ...` destructuring declaration.
    Destructured,
    /// A lambda's parameter, or its implicit `it`.
    Lambda,
    /// A `for` loop variable.
    Loop,
    Catch,
    /// A `when (val x = ...)` subject.
    Subject,
    /// A function declared in a block: `ty` is its declared return type,
    /// `None` when it declares none or returns its own type parameter.
    LocalFunction,
}

/// A name a function body binds, with where the syntax tree makes it
/// visible: a parameter in its whole function, a lambda parameter in its
/// lambda, a loop variable in the loop body, a caught exception in its catch
/// block, a `when` subject in the branches, and a local or local function
/// from the end of its declaration to the end of the enclosing block.
#[derive(Clone, Debug)]
pub(crate) struct Binding {
    pub(crate) name: String,
    pub(crate) kind: Kind,
    /// Start byte of the declaring node.
    pub(crate) at: usize,
    /// The bytes in which the name refers to this binding.
    pub(crate) scope: (usize, usize),
    /// The declared type's name (qualified, without type arguments).
    pub(crate) ty: Option<String>,
    pub(crate) init: Init,
    /// Resolve a block-local type name where the binding is declared.
    pub(crate) local_classifier: Option<LocalClassifier>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum LocalClassifier {
    /// Name byte of the block-local class.
    Class(usize),
    /// A nested declaration shadows that class with a type parameter.
    TypeParameter,
}

impl Binding {
    pub(crate) fn classifier(&self) -> Option<&str> {
        match (&self.ty, &self.init) {
            (Some(ty), _) | (None, Init::Constructor(ty)) => Some(ty),
            _ => None,
        }
    }
}

struct LocalClass {
    name: String,
    at: usize,
    scope: std::ops::Range<usize>,
}

/// The class members and the function-body bindings of one Kotlin file.
#[derive(Debug, Default)]
pub(crate) struct Facts {
    pub(crate) members: Vec<Member>,
    pub(crate) bindings: Vec<Binding>,
    pub(crate) casts: Vec<CastCall>,
}

#[derive(Debug)]
pub(crate) struct CastCall {
    pub(crate) at: usize,
    pub(crate) ty: String,
    pub(crate) method: String,
}

// A parenthesized non-null cast supplies the dispatch type at this one
// call. Never promote it to the type of the variable at later sites.
fn cast_call(node: Node, src: &[u8]) -> Option<CastCall> {
    let call = text(node, src);
    if !call.contains(" as ") || node.has_error() {
        return None;
    }
    let navigation = *node.children().first()?;
    if navigation.ty() != b"navigation_expression" {
        return None;
    }
    let receiver = *navigation.children().first()?;
    let start = match receiver.ty() {
        b"parenthesized_expression" => receiver.start(),
        // The Kotlin grammar can attach a parenthesized cast starting a
        // new line to the previous expression as a trailing call suffix.
        // Recover only that exact suffix, never a same-line argument.
        b"call_expression" => {
            let mut parts = receiver.children().into_iter().rev();
            let suffix = parts.next()?;
            let previous = parts.next()?;
            if suffix.ty() != b"call_suffix"
                || !src[previous.end()..suffix.start()].contains(&b'\n')
            {
                return None;
            }
            suffix.start()
        }
        _ => return None,
    };
    let call = call.get(start - node.start()..)?;
    let (cast, rest) = call.strip_prefix('(')?.split_once(')')?;
    let (value, ty) = cast.split_once(" as ")?;
    let ty = ty.trim();
    let ty = if let Some((base, args)) = ty.split_once('<') {
        if !args
            .strip_suffix('>')?
            .split(',')
            .all(|arg| arg.trim() == "*")
        {
            return None;
        }
        base
    } else {
        ty
    };
    let tail = rest.trim_start().strip_prefix('.')?.trim_start();
    let (name, _) = tail.split_once('(')?;
    let name = name.trim_end();
    let ident = |s: &str| !s.is_empty() && s.chars().all(|ch| ch.is_alphanumeric() || ch == '_');
    if !ident(value.trim()) || !ident(ty) || !capitalized(ty) || !ident(name) {
        return None;
    }
    Some(CastCall {
        at: start + call.len() - tail.len(),
        ty: ty.to_owned(),
        method: name.to_owned(),
    })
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
                .map(|n| n.rsplit('.').next().unwrap_or_default().to_owned());
            match name {
                Some(name) if suffix && last.as_deref().is_some_and(capitalized) => {
                    Init::Constructor(name)
                }
                Some(path_name) if suffix => {
                    let name = path_name.rsplit('.').next().unwrap_or_default().to_owned();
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
                            receiver: Some(
                                r.rsplit('.').next().unwrap_or_default().trim().to_owned(),
                            ),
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

// The initializer of a `val`/`var` whose children are `kids`.
fn initializer(kids: &[Node], src: &[u8]) -> Init {
    if kids
        .iter()
        .any(|c| matches!(c.ty(), b"property_delegate" | b"getter"))
    {
        return Init::Unknown;
    }
    match kids
        .iter()
        .position(|c| c.ty() == b"=")
        .and_then(|i| kids.get(i + 1).copied())
        .filter(|v| v.ty() != b")")
    {
        Some(v) => init(v, src),
        None => Init::None,
    }
}

// The declared name and type of a `variable_declaration` or `parameter`.
fn named(n: Node, src: &[u8]) -> Option<(String, Option<String>)> {
    let kids = n.all_children();
    let name = kids.iter().find(|c| c.ty() == b"simple_identifier")?;
    Some((
        text(*name, src).to_owned(),
        kids.iter().find_map(|c| type_name(*c, src)),
    ))
}

// The names a `variable_declaration` or `multi_variable_declaration` binds.
fn variables(n: Node, src: &[u8]) -> Vec<(String, Option<String>, bool)> {
    match n.ty() {
        b"variable_declaration" => named(n, src)
            .map(|(name, ty)| (name, ty, false))
            .into_iter()
            .collect(),
        b"multi_variable_declaration" => n
            .all_children()
            .into_iter()
            .filter(|c| c.ty() == b"variable_declaration")
            .filter_map(|c| named(c, src))
            .map(|(name, ty)| (name, ty, true))
            .collect(),
        _ => Vec::new(),
    }
}

// The names node `n` binds, each with the bytes the tree makes it visible in.
fn bindings_of(n: Node, src: &[u8], out: &mut Vec<Binding>, classes: &mut Vec<LocalClass>) {
    let kids = n.all_children();
    let mut add = |name: String, kind, at, scope, ty, init| {
        out.push(Binding {
            name,
            kind,
            at,
            scope,
            ty,
            init,
            local_classifier: None,
        })
    };
    match n.ty() {
        b"function_declaration" | b"anonymous_function" | b"secondary_constructor" => {
            for list in kids
                .iter()
                .filter(|c| c.ty() == b"function_value_parameters")
            {
                for p in list
                    .all_children()
                    .into_iter()
                    .filter(|c| c.ty() == b"parameter")
                {
                    if let Some((name, ty)) = named(p, src) {
                        add(
                            name,
                            Kind::Parameter,
                            p.start(),
                            (n.start(), n.end()),
                            ty,
                            Init::None,
                        );
                    }
                }
            }
        }
        b"statements" => {
            let end = n.end();
            for d in kids {
                let parts = d.all_children();
                match d.ty() {
                    b"class_declaration" => {
                        if let Some(name) = parts.iter().find(|c| c.ty() == b"type_identifier") {
                            classes.push(LocalClass {
                                name: text(*name, src).to_owned(),
                                at: name.start(),
                                scope: d.start()..end,
                            });
                        }
                    }
                    b"property_declaration" => {
                        let init = initializer(&parts, src);
                        for v in &parts {
                            for (name, ty, destructured) in variables(*v, src) {
                                let (kind, init) = if destructured {
                                    (Kind::Destructured, Init::Unknown)
                                } else {
                                    (Kind::Local, init.clone())
                                };
                                add(name, kind, d.start(), (d.end(), end), ty, init);
                            }
                        }
                    }
                    b"function_declaration" => {
                        let Some(name) = parts.iter().find(|c| c.ty() == b"simple_identifier")
                        else {
                            continue;
                        };
                        // The return type follows the parameter list; a
                        // function's own type parameter is no type.
                        let after = parts
                            .iter()
                            .position(|c| c.ty() == b"function_value_parameters")
                            .map_or(parts.len(), |i| i + 1);
                        let ty = parts[after..]
                            .iter()
                            .take_while(|c| c.ty() != b"function_body")
                            .find_map(|c| type_name(*c, src));
                        let own: Vec<String> = parts
                            .iter()
                            .filter(|c| c.ty() == b"type_parameters")
                            .flat_map(|t| t.all_children())
                            .filter(|t| t.ty() == b"type_parameter")
                            .filter_map(|t| {
                                let kids = t.all_children();
                                let name = kids.iter().find(|c| c.ty() == b"type_identifier")?;
                                Some(text(*name, src).to_owned())
                            })
                            .collect();
                        let ty = ty.filter(|t| !own.contains(t));
                        add(
                            text(*name, src).to_owned(),
                            Kind::LocalFunction,
                            d.start(),
                            (d.end(), end),
                            ty,
                            Init::None,
                        );
                    }
                    _ => {}
                }
            }
        }
        b"when_expression" => {
            for subject in kids.iter().filter(|c| c.ty() == b"when_subject") {
                let parts = subject.all_children();
                if !parts.iter().any(|c| c.ty() == b"val") {
                    continue;
                }
                let init = initializer(&parts, src);
                for v in &parts {
                    for (name, ty, _) in variables(*v, src) {
                        add(
                            name,
                            Kind::Subject,
                            subject.start(),
                            (subject.end(), n.end()),
                            ty,
                            init.clone(),
                        );
                    }
                }
            }
        }
        b"for_statement" => {
            let Some(body) = kids.iter().find(|c| c.ty() == b"control_structure_body") else {
                return;
            };
            for v in &kids {
                for (name, ty, _) in variables(*v, src) {
                    add(
                        name,
                        Kind::Loop,
                        v.start(),
                        (body.start(), body.end()),
                        ty,
                        Init::None,
                    );
                }
            }
        }
        b"catch_block" => {
            if let Some(name) = kids.iter().find(|c| c.ty() == b"simple_identifier") {
                let ty = kids.iter().find_map(|c| type_name(*c, src));
                add(
                    text(*name, src).to_owned(),
                    Kind::Catch,
                    name.start(),
                    (n.start(), n.end()),
                    ty,
                    Init::None,
                );
            }
        }
        b"lambda_literal" => {
            match kids.iter().find(|c| c.ty() == b"lambda_parameters") {
                Some(list) => {
                    for v in list.all_children() {
                        for (name, ty, _) in variables(v, src) {
                            add(
                                name,
                                Kind::Lambda,
                                v.start(),
                                (n.start(), n.end()),
                                ty,
                                Init::None,
                            );
                        }
                    }
                }
                // A lambda without parameters binds `it`.
                None => add(
                    "it".to_owned(),
                    Kind::Lambda,
                    n.start(),
                    (n.start(), n.end()),
                    None,
                    Init::None,
                ),
            }
        }
        _ => {}
    }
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
                range: (t.start(), t.end()),
                private: false,
                property: false,
                ty: kids.iter().find_map(|c| type_name(*c, src)),
                init: Init::None,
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
    let mut original = original.to_vec();
    let mut parser = Parser::new(unsafe { tree_sitter_kotlin() });
    let Some(tree) = parser.parse(&original) else {
        return;
    };
    let Some(tree) = recover(&mut parser, tree, &mut original, |_, _| false, 4) else {
        return;
    };
    let original = &original[..];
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

// The grammar reads a nested class body followed on its line by the
// enclosing body's `}` or by another member as an error, and loses every
// declaration around it, as in `class A { class B { fun f() = 1 } }`.
// Kotlin reads the same with a line break there. In an error node, a line
// break in the spaces after each `}` keeps every byte where it was, so the
// declarations parse at their own offsets; so does a `;` right after a
// `}`, which separates as the line break does. The declaration parser
// also uses this retry when it recovers a nested class in a clean tree.
pub(super) fn separate_closing_braces(root: Node, src: &mut [u8], separator: u8) -> bool {
    let mut changed = false;
    let mut stack = vec![(root, 0usize)];
    while let Some((n, depth)) = stack.pop() {
        if depth > 256 {
            continue;
        }
        if n.ty() != b"ERROR" {
            stack.extend(n.all_children().into_iter().map(|c| (c, depth + 1)));
            continue;
        }
        let mut closes = Vec::new();
        let mut tokens = vec![(n, depth)];
        while let Some((t, d)) = tokens.pop() {
            let kids = t.all_children();
            if kids.is_empty() && t.ty() == b"}" {
                closes.push(t.end());
            } else if d <= 256 {
                tokens.extend(kids.into_iter().map(|c| (c, d + 1)));
            }
        }
        for at in closes {
            // A `;` right after the brace separates as a line break does.
            if src.get(at) == Some(&b';') && separator != b';' {
                src[at] = separator;
                changed = true;
                continue;
            }
            let blank = src[at..]
                .iter()
                .take_while(|&&b| b == b' ' || b == b'\t')
                .count();
            let next = src.get(at + blank).copied();
            if blank > 0 && next.is_some_and(|b| b == b'}' || b == b'_' || b.is_ascii_alphabetic())
            {
                src[at] = separator;
                changed = true;
            }
        }
    }
    changed
}

// Re-parse `src` while a recovery pass changes it: `extra` (such as the mask's
// own) and the closing-brace separation above.
fn recover(
    parser: &mut Parser,
    mut tree: Tree,
    src: &mut [u8],
    extra: impl Fn(Node, &mut [u8]) -> bool,
    retries: usize,
) -> Option<Tree> {
    for _ in 0..retries {
        let root = unsafe { ts_tree_root_node(tree.0) };
        let lost = extra(root, src);
        if !separate_closing_braces(root, src, b'\n') && !lost {
            break;
        }
        tree = parser.parse(src)?;
    }
    Some(tree)
}

/// Every class member and function-body binding of a Kotlin file, in source
/// order, or `None` when the file cannot be parsed: no members is then not
/// known.
pub(crate) fn shared(file: &File) -> Option<&std::sync::Arc<Facts>> {
    if file.kotlin.get().is_none() {
        let facts = read(&file.path, &file.content)?;
        let _ = file.kotlin.set(facts.into());
    }
    file.kotlin.get()
}

pub(super) fn project(file: &mut File, tree: &Tree) {
    // A Kotlin scope view may need a newline after an adjacent closing
    // brace, even when the declaration grammar accepted the input.
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut masked = file.content.clone();
    let lost = mask::kotlin_lost(root, &mut masked);
    let facts = if separate_closing_braces(root, &mut masked, b'\n') || lost {
        let mut parser = Parser::new(unsafe { tree_sitter_kotlin() });
        let Some(tree) = parser.parse(&masked) else {
            return;
        };
        let Some(tree) = recover(
            &mut parser,
            tree,
            &mut masked,
            |root, m| mask::kotlin_lost(root, m),
            3,
        ) else {
            return;
        };
        collect(&tree, &file.content, &masked)
    } else {
        collect(tree, &file.content, &file.content)
    };
    if let Some(facts) = facts {
        let _ = file.kotlin.set(facts.into());
    }
}

pub(crate) fn read(path: &str, src: &[u8]) -> Option<Facts> {
    let mut masked = mask::kotlin(src, path.ends_with(".kts"));
    let mut parser = Parser::new(unsafe { tree_sitter_kotlin() });
    let tree = parser.parse(&masked)?;
    let tree = recover(
        &mut parser,
        tree,
        &mut masked,
        |root, m| mask::kotlin_lost(root, m),
        4,
    )?;
    collect(&tree, src, &masked)
}

fn collect(tree: &Tree, original: &[u8], src: &[u8]) -> Option<Facts> {
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut out = Vec::new();
    let mut bindings = Vec::new();
    let mut classes = Vec::new();
    let mut collapsed = Vec::new();
    let mut casts = Vec::new();
    let mut stack = vec![(root, 0usize, None::<(usize, String)>)];
    while let Some((n, depth, enclosing)) = stack.pop() {
        if depth > 64 {
            continue;
        }
        if n.ty() == b"call_expression" {
            if let Some(site) = cast_call(n, src) {
                casts.push(site);
            }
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
                range: (n.start(), n.end()),
                private: private(n, src),
                property: false,
                ty: None,
                init: Init::None,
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
                range: (n.start(), n.end()),
                private: false,
                property: false,
                ty: None,
                init: Init::None,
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
                                range: (p.start(), p.end()),
                                private: private(p, src),
                                property: kids.iter().any(|c| c.ty() == b"binding_pattern_kind"),
                                ty: kids.iter().find_map(|c| type_name(*c, src)),
                                init: Init::None,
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
                            out.push(Member {
                                class: n.start(),
                                owner: owner.clone(),
                                name: text(*name, src).to_owned(),
                                range: (p.start(), p.end()),
                                private: private(p, src),
                                property: true,
                                ty: decl_kids.iter().find_map(|c| type_name(*c, src)),
                                init: initializer(&kids, src),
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
        bindings_of(n, src, &mut bindings, &mut classes);
        for c in n.all_children() {
            stack.push((c, depth + 1, inside.clone()));
        }
    }
    unmasked_type_parameters(original, &collapsed, &mut out);
    out.sort_by_key(|m| (m.range.0, m.class));
    if !classes.is_empty() {
        for b in &mut bindings {
            let Some(name) = b.classifier() else { continue };
            b.local_classifier = classes
                .iter()
                .filter(|c| c.name == name && c.scope.contains(&b.at))
                .max_by_key(|c| c.at)
                .map(|c| {
                    // Only declarations inside the class's scope can shadow
                    // it. An outer function's type parameter loses to it.
                    let first = out.partition_point(|m| m.range.0 < c.scope.start);
                    if type_parameters_at(&out[first..], b.at).contains_key(name) {
                        LocalClassifier::TypeParameter
                    } else {
                        LocalClassifier::Class(c.at)
                    }
                });
        }
    }
    bindings.sort_by_key(|b| (b.scope.0, b.at));
    casts.retain(|site| {
        !classes
            .iter()
            .any(|c| c.name == site.ty && c.scope.contains(&site.at))
            && !type_parameters_at(&out, site.at).contains_key(&site.ty)
    });
    casts.sort_unstable_by_key(|site| site.at);
    Some(Facts {
        casts,
        members: out,
        bindings,
    })
}

/// The property among `members` that a field symbol of that name, declared
/// by a class named `owner` and covering the bytes `range`, is: same owner,
/// and their syntax nodes overlap (a constructor property's symbol can start
/// at its class header). Two candidates leave it unknown.
pub(crate) fn find<'m>(
    members: &'m [Member],
    owner: &str,
    name: &str,
    range: (usize, usize),
) -> Option<&'m Member> {
    let mut found = members.iter().filter(|m| {
        m.property
            && m.owner == owner
            && m.name == name
            && m.range.0 < range.1.max(range.0 + 1)
            && range.0 < m.range.1
    });
    match (found.next(), found.next()) {
        (Some(m), None) => Some(m),
        _ => None,
    }
}

/// Where the declaration of a symbol named `name` spanning `start..end` sits
/// in `src`: the first whole-word occurrence of its name, else its start.
/// A symbol's range can open on modifiers or annotations before the node.
pub(crate) fn anchor(src: &[u8], start: usize, end: usize, name: &str) -> usize {
    let end = end.min(src.len());
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let name = name.as_bytes();
    (start < end && !name.is_empty())
        .then(|| {
            (start..end.saturating_sub(name.len() - 1)).find(|&i| {
                src[i..].starts_with(name)
                    && (i == 0 || !word(src[i - 1]))
                    && src.get(i + name.len()).is_none_or(|&b| !word(b))
            })
        })
        .flatten()
        .unwrap_or(start)
}

/// The declaration among `members` (filtered by `kind`) that a symbol whose
/// syntax node starts at byte `start` is: the one starting there, else the
/// innermost one whose node contains `at` (see `anchor`). A nested
/// declaration of the same name never stands in for its enclosing one, nor
/// the other way round.
pub(crate) fn declaration<'m>(
    members: &'m [Member],
    kind: impl Fn(&Member) -> bool,
    start: usize,
    at: usize,
) -> Option<&'m Member> {
    let candidates = || members.iter().filter(|m| kind(m));
    candidates().find(|m| m.binding == start).or_else(|| {
        candidates()
            .filter(|m| m.range.0 <= at && at < m.range.1)
            .max_by_key(|m| m.range.0)
    })
}

/// The innermost class or object declaration whose syntax node contains
/// byte `at`.
pub(crate) fn enclosing_class(members: &[Member], at: usize) -> Option<&Member> {
    members
        .iter()
        .filter(|m| m.class_decl && m.range.0 <= at && at < m.range.1)
        .max_by_key(|m| m.range.0)
}

/// The type parameters visible at byte `at`, by name with their bound
/// (empty when unbounded), the innermost declaration first: read from the
/// declarations whose syntax nodes contain `at`, from the innermost out. A
/// function's or local class's enclosing declarations stay visible; a class
/// nested in a class sees its enclosing class's parameters only when it is
/// `inner`, and an object never does.
pub(crate) fn type_parameters_at(
    members: &[Member],
    at: usize,
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let mut enclosing: Vec<&Member> = members
        .iter()
        .filter(|m| (m.class_decl || m.function_decl) && m.range.0 <= at && at < m.range.1)
        .collect();
    enclosing.sort_by_key(|m| std::cmp::Reverse((m.range.0, m.range.1 - m.range.0)));
    let mut blocked = false;
    for (i, decl) in enclosing.iter().enumerate() {
        if blocked && decl.class_decl {
            break;
        }
        blocked = false;
        for m in members
            .iter()
            .filter(|m| m.type_parameter && m.class == decl.binding)
        {
            out.entry(m.name.clone())
                .or_insert_with(|| m.ty.clone().unwrap_or_default());
        }
        // A class nested directly in a class cuts off the outer class's
        // parameters unless it is `inner`; in a function it keeps them.
        if decl.class_decl && !decl.inner {
            blocked = enclosing.get(i + 1).is_some_and(|next| next.class_decl);
        }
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

#[test]
fn kotlin_cast_receivers_only_apply_to_explicit_call_sites() {
    let src = br#"
fun run(value: Any) {
    val sample = "(value as Example).fake()"
    (value as Example<*, *>).runNow()
    value.unknown()
    (value as? Example)?.skip()
}
fun <Other> generic(value: Any) {
    (value as Other).other()
}
"#;
    let facts = read("Example.kt", src).expect("Kotlin facts");
    assert_eq!(facts.casts.len(), 1, "{:?}", facts.casts);
    let cast = &facts.casts[0];
    assert_eq!(cast.ty, "Example");
    assert_eq!(cast.method, "runNow");
    assert!(src[cast.at..].starts_with(b"runNow("));
}

#[cfg(test)]
mod tests {
    use super::*;

    // The bytes of the first occurrence of `needle` in `src`.
    fn span(src: &[u8], needle: &str) -> (usize, usize) {
        let start = src
            .windows(needle.len())
            .position(|w| w == needle.as_bytes())
            .unwrap_or_else(|| panic!("{needle}"));
        (start, start + needle.len())
    }

    #[test]
    fn members_modifiers_types_and_initializers() {
        let src = b"open class Base(\n    private\n    val Hidden: Other,\n    protected val Fallback: Other,\n    Plain: Fallback\n) {\n    @Volatile private\n    var Body: Other = Other()\n    val Alias = Plain\n    val Obj = ui.Fallback\n    val Lazy by lazy { Other() }\n    val Getter get() = Other()\n    val Called = make()\n}\n";
        let members = read("A.kt", src).unwrap().members;
        let none = |_: Option<&str>, _: &str| String::new();
        let get = |name: &str| members.iter().find(|m| m.name == name).unwrap();
        assert!(get("Hidden").private && get("Hidden").property);
        assert!(!get("Fallback").private);
        assert!(!get("Plain").property);
        assert!(get("Body").private, "modifiers on the line before the name");
        assert_eq!(
            get("Body").range,
            (span(src, "@Volatile").0, span(src, "Other()").1)
        );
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
        let found =
            |owner: &str, name: &str, needle| find(&members, owner, name, span(src, needle));
        assert_eq!(
            found("Base", "Body", "var Body").map(|m| &m.name[..]),
            Some("Body")
        );
        assert_eq!(
            found("Base", "Hidden", "open class Base(\n    private").map(|m| &m.name[..]),
            Some("Hidden")
        );
        assert!(
            found("Other", "Body", "var Body").is_none(),
            "another owner"
        );
        assert!(
            found("Base", "Plain", "Plain: Fallback").is_none(),
            "not a property"
        );
    }

    #[test]
    fn one_line_classes_and_enum_bodies_keep_their_owner() {
        let src = b"class A(val Fallback: Other); class B(val Fallback: Third) {\n    fun f() = 1\n}\nenum class E { ONE; val Fallback: Other = Other() }\n";
        let members = read("A.kt", src).unwrap().members;
        let none = |_: Option<&str>, _: &str| String::new();
        let b = find(&members, "B", "Fallback", span(src, "val Fallback: Third")).unwrap();
        assert_eq!(resolved_type(&members, b, &none), "Third");
        let e = find(
            &members,
            "E",
            "Fallback",
            span(src, "val Fallback: Other ="),
        )
        .unwrap();
        assert_eq!(resolved_type(&members, e, &none), "Other");
    }

    #[test]
    fn members_that_call_through_each_other_end_unknown() {
        let src = b"class C { val A = B.f(); val B = A.g(); val D = D.h(); fun m() = A.g() }\nclass E { val X = a.b.make(); val Y = Outer.Inner.make() }\n";
        let members = read("A.kt", src).unwrap().members;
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
        let members = read("A.kt", src).unwrap().members;
        let boxed = type_parameters_at(&members, span(src, "Box").0);
        assert_eq!(boxed.get("A").map(String::as_str), Some("Other"));
        assert_eq!(boxed.get("B").map(String::as_str), Some(""));
        assert_eq!(
            boxed.get("C").map(String::as_str),
            Some("Third"),
            "where clause"
        );
        let shelf = type_parameters_at(&members, span(src, "Shelf").0);
        assert_eq!(shelf.get("Fallback").map(String::as_str), Some(""));
        assert!(!shelf.contains_key("A"), "another class's");
        // A property named like a type parameter is still the property.
        let none = |_: Option<&str>, _: &str| String::new();
        let a = find(&members, "Box", "A", span(src, "val A = 1")).unwrap();
        assert_eq!(resolved_type(&members, a, &none), "");
    }

    fn layouts(multi: &str) -> [String; 2] {
        [multi.to_owned(), one_line(multi)]
    }

    #[test]
    fn scope_comes_from_the_enclosing_declarations_in_either_layout() {
        let multi = "class Outer<A : Other, B> {\n    inner class In {\n        fun <B : Third> f() = 1\n    }\n    class Nested {\n        fun g() = 1\n    }\n    object Obj {\n        fun o() = 1\n    }\n}\nfun <T : Other> top() {\n    class Local {\n        fun l() = 1\n    }\n}\n";
        for src in layouts(multi) {
            let src = src.as_bytes();
            let members = read("A.kt", src).unwrap().members;
            let at = |needle: &str| type_parameters_at(&members, span(src, needle).0);
            let inner = at("f()");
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
            assert!(
                at("g()").is_empty(),
                "a nested class does not see the outer's"
            );
            assert!(at("o()").is_empty(), "nor does an object");
            assert_eq!(
                at("l()").get("T").map(String::as_str),
                Some("Other"),
                "a local class sees its function's"
            );
        }
    }

    #[test]
    fn a_nested_body_closed_on_the_line_of_its_enclosing_body_parses() {
        let src = b"class A<F : Other> { inner class B { fun s(F: F) = F.icon() } }\n";
        let members = read("A.kt", src).unwrap().members;
        for name in ["A", "B"] {
            assert!(
                members.iter().any(|m| m.class_decl && m.name == name),
                "{name}"
            );
        }
        assert_eq!(
            type_parameters_at(&members, span(src, "s(").0)
                .get("F")
                .map(String::as_str),
            Some("Other")
        );
    }

    #[test]
    fn bindings_are_visible_where_the_tree_scopes_them() {
        let multi = "fun f(A: Other) {\n    val B = Third()\n    val (C, D: Third) = pair\n    for (E in xs) {\n        E.icon()\n    }\n    try {\n    } catch (G: Ex) {\n        G.icon()\n    }\n    when (val H = make()) {\n        else -> H.icon()\n    }\n    xs.forEach { K: Other ->\n        K.icon()\n    }\n    xs.map {\n        it.icon()\n    }\n    fun top(): Third {\n        return Third()\n    }\n    fun <G> gen(): G = error()\n    fun bare() = Third()\n}\n";
        for src in layouts(multi) {
            let bytes = src.as_bytes();
            let facts = read("A.kt", bytes).unwrap();
            let get = |name: &str| {
                facts
                    .bindings
                    .iter()
                    .find(|b| b.name == name)
                    .unwrap_or_else(|| panic!("{name} in {src}"))
            };
            let covers = |name: &str, needle: &str| {
                let at = span(bytes, needle).0;
                let b = get(name);
                b.scope.0 <= at && at < b.scope.1
            };
            assert_eq!(get("A").kind, Kind::Parameter);
            assert_eq!(get("A").ty.as_deref(), Some("Other"));
            assert_eq!(get("B").init, Init::Constructor("Third".into()));
            assert!(
                !covers("B", "Third()"),
                "its initializer reads the outer name"
            );
            assert!(covers("B", "pair"));
            assert_eq!(get("D").kind, Kind::Destructured);
            assert_eq!(get("D").ty.as_deref(), Some("Third"));
            assert!(covers("E", "E.icon") && !covers("E", "try"));
            assert!(covers("G", "G.icon") && !covers("G", "when"));
            assert!(covers("H", "H.icon") && !covers("H", "make"));
            assert!(covers("K", "K.icon") && !covers("K", "it.icon"));
            assert!(covers("it", "it.icon"));
            assert_eq!(get("top").kind, Kind::LocalFunction);
            assert_eq!(get("top").ty.as_deref(), Some("Third"));
            assert!(
                !covers("top", "return Third"),
                "visible after its declaration"
            );
            assert!(covers("top", "fun <G>"));
            assert_eq!(get("gen").ty, None, "its own type parameter is no type");
            assert_eq!(get("bare").ty, None, "no declared return type");
        }
    }
}

#[cfg(test)]
pub(crate) fn one_line(multi: &str) -> String {
    let mut out = String::new();
    let mut one = String::new();
    for line in multi.lines().filter(|l| !l.trim().is_empty()) {
        // An unindented line other than a closing brace starts a declaration.
        if !line.starts_with([' ', '\t', '}']) && !one.is_empty() {
            out.push_str(one.trim());
            out.push('\n');
            one.clear();
        }
        let line = line.trim();
        let joined = one.trim_end();
        let separate = !(joined.is_empty()
            || joined.ends_with(['{', '(', ','])
            || joined.ends_with("->")
            || line.starts_with(['}', ')']));
        one = format!("{joined}{} {line}", if separate { ";" } else { "" });
    }
    out.push_str(one.trim());
    out.push('\n');
    out
}
