//! Type parameters bound by declarations. A name a declaration binds as a
//! type parameter refers to that parameter inside the declaration, never to a
//! repository type of the same name. Only byte ranges and names leave the tree.
use super::*;
use std::collections::HashSet;

/// A declaration's byte range and the type parameter names it binds. A
/// barrier hides the names of enclosing scopes, as a Java static member does;
/// `hides` lists names the declaration itself defines, as a Python class body
/// does, so an enclosing parameter of that name is not in scope inside it.
/// `assigned` marks a scope of Python TypeVar assignments, in a module, class
/// body or function body, which a known nearer binding of the name overrides.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Scope {
    start: usize,
    end: usize,
    row: (usize, usize),
    names: Vec<String>,
    hides: Vec<String>,
    barrier: bool,
    assigned: bool,
}

/// Where a declaration sits: a byte offset, or a zero-based row when the
/// symbol carries no byte range.
#[derive(Clone, Copy)]
pub(crate) enum At {
    Byte(usize),
    Row(usize),
}

impl Scope {
    fn contains(&self, at: At) -> bool {
        match at {
            At::Byte(b) => self.start <= b && b < self.end,
            At::Row(r) => self.row.0 <= r && r <= self.row.1,
        }
    }
}

/// Whether `name` is a type parameter in scope at `at`: the innermost
/// enclosing scope that binds or hides it decides. Without `assigned`, Python
/// TypeVar assignment scopes are skipped, as when a nearer binding of the
/// name, such as a function-local import, is known; PEP 695 lists still bind.
pub(crate) fn binds(scopes: &[Scope], at: At, name: &str, assigned: bool) -> bool {
    let inner = scopes
        .iter()
        .filter(|s| s.barrier && s.contains(at))
        .map(|s| s.start)
        .max()
        .unwrap_or(0);
    let has = |names: &[String]| names.iter().any(|n| n == name);
    scopes
        .iter()
        .filter(|s| {
            (assigned || !s.assigned)
                && s.start >= inner
                && s.contains(at)
                && (has(&s.names) || has(&s.hides))
        })
        .max_by_key(|s| (s.start, has(&s.names)))
        .is_some_and(|s| has(&s.names))
}

pub(crate) fn supported(language: &str) -> bool {
    families::lookup(language).is_some_and(|(_, backend)| backend.type_view.is_some())
}

/// Names a file could bind as type parameters, found by one pass over the
/// source: an identifier that opens or follows a comma inside `<...>` or
/// `[...]`. Only files with a candidate are parsed.
pub(crate) fn candidates<'a>(language: &str, src: &'a [u8]) -> Option<HashSet<&'a [u8]>> {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    if language == "Python" {
        // TypeVar assignments and PEP 695 lists such as `def f[T]`,
        // `class Box[T]` and `type Pair[T]`: any name may be bound.
        let header = |kw: &[u8]| {
            src.windows(kw.len()).enumerate().any(|(i, w)| {
                if w != kw || i > 0 && word(src[i - 1]) {
                    return false;
                }
                let rest = &src[i + kw.len()..];
                let gap = rest.iter().take_while(|b| b.is_ascii_whitespace()).count();
                let name = rest[gap..].iter().take_while(|b| word(**b)).count();
                gap > 0 && name > 0 && rest[gap + name..].trim_ascii_start().starts_with(b"[")
            })
        };
        return ([&b"TypeVar"[..], b"ParamSpec"]
            .iter()
            .any(|n| src.windows(n.len()).any(|w| w == *n))
            || [&b"def"[..], b"class", b"type"].into_iter().any(header))
        .then(HashSet::new);
    }
    let mut out = HashSet::new();
    let mut open = Vec::new();
    let (mut previous, mut last) = (&b""[..], 0u8);
    let mut i = 0;
    while i < src.len() {
        let b = src[i];
        if word(b) {
            let start = i;
            while i < src.len() && word(src[i]) {
                i += 1;
            }
            let token = &src[start..i];
            if matches!(open.last(), Some(b'<' | b'['))
                && (b"<[,+-".contains(&last)
                    || matches!(
                        previous,
                        b"typename" | b"class" | b"in" | b"out" | b"reified"
                    ))
            {
                out.insert(token);
            }
            (previous, last) = (token, b'a');
            continue;
        }
        match b {
            // `x < y` compares. A type parameter list hugs the name before it,
            // as in `Box< T >` and `f<\n  T,\n>`, or follows `template`.
            b'<' if src.get(i + 1).is_some_and(u8::is_ascii_whitespace)
                && !(i > 0 && word(src[i - 1]))
                && previous != b"template"
                && src.get(i + 1) != Some(&b'\n') => {}
            b'<' | b'[' | b'(' | b'{' => open.push(b),
            b'>' if open.last() == Some(&b'<') => {
                open.pop();
            }
            b')' | b']' | b'}' => {
                let opener = match b {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                while open.pop().is_some_and(|o| o != opener) {}
            }
            b';' => {
                while open.last() == Some(&b'<') {
                    open.pop();
                }
            }
            _ => {}
        }
        if !b.is_ascii_whitespace() {
            (previous, last) = (b"", b);
        }
        i += 1;
    }
    (!out.is_empty()).then_some(out)
}

pub(crate) fn scopes(path: &str, language: &str, src: &[u8]) -> Option<Vec<Scope>> {
    let read = families::lookup(language)?.1.type_view?;
    let tree = read(path, src)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    Some(scopes_from_root(root, language, src))
}

pub(super) fn scopes_from_root(root: Node, language: &str, src: &[u8]) -> Vec<Scope> {
    let assignments = if language == "Python" {
        python_type_vars(root, src)
    } else {
        Vec::new()
    };
    let module_vars: Vec<String> = assignments.iter().map(|(n, _)| n.clone()).collect();
    let mut out = Vec::new();
    // Keep one parent per sibling list. Popping from the end preserves
    // the walk order without searching from the root for each parent.
    let mut stack = vec![(None, vec![root])];
    while let Some((parent, siblings)) = stack.last_mut() {
        let Some(n) = siblings.pop() else {
            stack.pop();
            continue;
        };
        let parent = *parent;
        let depth = stack.len() - 1;
        let names = bound(n, language, src);
        let barrier = parent.is_some_and(|p| barrier(n, p, language, src));
        if language == "Python" {
            match n.ty() {
                b"class_definition" => python_members(n, src, &mut out),
                b"function_definition" => python_locals(n, src, &module_vars, &mut out),
                _ => {}
            }
        } else if let Some(scope) = parent
            .filter(|_| depth > 1)
            .and_then(|p| local_type(n, p, src))
        {
            out.push(scope);
        }
        if !names.is_empty() || barrier {
            // `const id = <T,>(x: T) => x` names the function outside its node:
            // its name is in scope, but an annotation such as `const f: (x: T)
            // => T = <T>(x: T) => x` sits before the parameter list and names
            // the outer T.
            let label = if matches!(
                n.ty(),
                b"arrow_function" | b"function_expression" | b"function"
            ) {
                parent.and_then(|parent| match parent.ty() {
                    b"variable_declarator" | b"public_field_definition" => parent.field(b"name"),
                    b"pair" => parent.field(b"key"),
                    b"assignment_expression" => parent.field(b"left"),
                    _ => None,
                })
            } else {
                None
            };
            // A Go receiver's parameters start at `[`: in `func (b Box[Box])`
            // the receiver's base type is the named type itself.
            let first = receiver_type_arguments(n, language).unwrap_or(n);
            for (from, to) in [(first, n)].into_iter().chain(label.map(|l| (l, l))) {
                out.push(Scope {
                    start: from.start(),
                    end: to.end(),
                    row: (point(from, true), point(to, false)),
                    names: names.clone(),
                    hides: Vec::new(),
                    barrier,
                    assigned: false,
                });
            }
        }
        if depth + 1 < LIMIT as usize {
            let children = n.children();
            if !children.is_empty() {
                stack.push((Some(n), children));
            }
        }
    }
    // An eagerly evaluated annotation before `T = TypeVar("T")` names
    // whatever T was then, so each assignment binds from its own statement on.
    for (name, statement) in assignments {
        out.push(Scope {
            start: statement.start(),
            end: src.len(),
            row: (point(statement, true), usize::MAX),
            names: vec![name],
            hides: Vec::new(),
            barrier: false,
            assigned: true,
        });
    }
    out
}

// The zero-based row where `n` starts or ends.
fn point(n: Node, start: bool) -> usize {
    let p = unsafe {
        if start {
            ts_node_start_point(n)
        } else {
            ts_node_end_point(n)
        }
    };
    p.row as usize
}

// A Go method's receiver type arguments, as `[K, V]` in `Box[K, V]`.
fn receiver_type_arguments(n: Node, language: &str) -> Option<Node> {
    if language != "Go" || n.ty() != b"method_declaration" {
        return None;
    }
    let list = n.field(b"receiver")?;
    list.children().into_iter().find_map(|param| {
        let mut typ = param.field(b"type");
        while let Some(t) =
            typ.filter(|t| matches!(t.ty(), b"pointer_type" | b"parenthesized_type"))
        {
            typ = t.children().into_iter().next();
        }
        typ.filter(|t| t.ty() == b"generic_type")
            .and_then(|t| t.field(b"type_arguments"))
    })
}

// Declarations that cannot see the type parameters of enclosing ones: Java
// static members and nested types, Kotlin nested classes and objects that are
// not `inner`, and Rust items declared inside a function body.
fn barrier(n: Node, parent: Node, language: &str, src: &[u8]) -> bool {
    let modifier = |m: &[u8]| {
        n.children()
            .into_iter()
            .filter(|c| c.ty() == b"modifiers")
            .any(|c| {
                c.text(src)
                    .split(|b| !b.is_ascii_alphanumeric())
                    .any(|w| w == m)
            })
    };
    match language {
        "Java" => match n.ty() {
            b"method_declaration" | b"class_declaration" => modifier(b"static"),
            b"interface_declaration" | b"enum_declaration" | b"record_declaration" => {
                parent.ty() == b"class_body" || parent.ty() == b"interface_body"
            }
            _ => false,
        },
        "Kotlin" => match n.ty() {
            b"companion_object" | b"object_declaration" => true,
            b"class_declaration" => parent.ty() == b"class_body" && !modifier(b"inner"),
            _ => false,
        },
        "Rust" => n.ty().ends_with(b"_item") && parent.ty() == b"block",
        _ => false,
    }
}

fn identifier(n: Node) -> bool {
    matches!(
        n.ty(),
        b"identifier" | b"type_identifier" | b"simple_identifier"
    )
}

fn name(n: Node, src: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(trim(n.text(src))).ok()?;
    (!s.is_empty()).then(|| s.to_owned())
}

// The names a declaration node binds through its own type parameter list.
fn bound(n: Node, language: &str, src: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    for list in n.children() {
        match (language, list.ty()) {
            ("Python", b"type_parameter") => {
                for p in list.children() {
                    // `T`, `T: int` and `*Ts` each name the parameter first.
                    let mut p = Some(p);
                    for _ in 0..2 {
                        if let Some(q) = p.filter(|q| !identifier(*q)) {
                            p = q.children().into_iter().next();
                        }
                    }
                    names.extend(p.filter(|p| identifier(*p)).and_then(|p| name(p, src)));
                }
            }
            ("Python", _) => {}
            (_, b"type_parameters" | b"type_parameter_list" | b"template_parameter_list") => {
                for p in list.children() {
                    names.extend(parameter(p, language, src));
                }
            }
            ("Go", b"parameter_list") if n.ty() == b"method_declaration" => {
                if n.field(b"receiver")
                    .is_some_and(|r| r.start() == list.start())
                {
                    receiver_arguments(list, src, &mut names);
                }
            }
            _ => {}
        }
    }
    if language == "Kotlin" && names.is_empty() && n.ty() == b"class_declaration" {
        kotlin_masked(n, src, &mut names);
    }
    names
}

fn parameter(p: Node, language: &str, src: &[u8]) -> Vec<String> {
    if identifier(p) {
        return name(p, src).into_iter().collect();
    }
    match p.ty() {
        // C++ value parameters, such as `int N`, and Rust lifetimes are not types.
        b"parameter_declaration" | b"optional_parameter_declaration" | b"lifetime" => Vec::new(),
        // Go declares several names before one constraint.
        b"type_parameter_declaration" if language == "Go" => p
            .children()
            .into_iter()
            .take_while(|c| identifier(*c))
            .filter_map(|c| name(c, src))
            .collect(),
        _ => p
            .field(b"name")
            .or_else(|| p.field(b"left"))
            .filter(|c| identifier(*c))
            .or_else(|| p.children().into_iter().find(|c| identifier(*c)))
            .and_then(|c| name(c, src))
            .into_iter()
            .collect(),
    }
}

// `func (q *Queue[K, V]) Push` binds K and V for the method.
fn receiver_arguments(list: Node, src: &[u8], names: &mut Vec<String>) {
    for param in list.children() {
        let mut typ = param.field(b"type");
        while let Some(t) =
            typ.filter(|t| matches!(t.ty(), b"pointer_type" | b"parenthesized_type"))
        {
            typ = t.children().into_iter().next();
        }
        let Some(args) = typ
            .filter(|t| t.ty() == b"generic_type")
            .and_then(|t| t.field(b"type_arguments"))
        else {
            continue;
        };
        for arg in args.children() {
            let arg = if arg.ty() == b"type_elem" {
                arg.children().into_iter().next()
            } else {
                Some(arg)
            };
            names.extend(arg.filter(|a| identifier(*a)).and_then(|a| name(a, src)));
        }
    }
}

// A type declared inside another declaration, such as a local class in a
// method, hides an enclosing type parameter of its name in the block that
// declares it. Top-level declarations never sit inside a generic scope.
fn local_type(n: Node, parent: Node, src: &[u8]) -> Option<Scope> {
    if !matches!(
        n.ty(),
        b"class_declaration"
            | b"interface_declaration"
            | b"enum_declaration"
            | b"record_declaration"
            | b"struct_declaration"
            | b"type_alias_declaration"
            | b"struct_item"
            | b"enum_item"
            | b"trait_item"
            | b"type_item"
            | b"class_specifier"
            | b"struct_specifier"
            | b"protocol_declaration"
    ) {
        return None;
    }
    let declared = n
        .field(b"name")
        .filter(|c| identifier(*c))
        .or_else(|| n.children().into_iter().find(|c| identifier(*c)))
        .and_then(|c| name(c, src))?;
    let (start, end) = unsafe { (ts_node_start_point(parent), ts_node_end_point(parent)) };
    Some(Scope {
        start: parent.start(),
        end: parent.end(),
        row: (start.row as usize, end.row as usize),
        names: Vec::new(),
        hides: vec![declared],
        barrier: false,
        assigned: false,
    })
}

#[path = "../lang/jvm/type_parameters.rs"]
mod jvm_type_parameters;
use self::jvm_type_parameters::kotlin_masked;

#[path = "../lang/python/type_parameters.rs"]
mod python_type_parameters;
use self::python_type_parameters::{python_locals, python_members, python_type_vars};

#[cfg(test)]
mod tests {
    use super::candidates;

    fn has(language: &str, src: &str, want: &[&str]) {
        let found = candidates(language, src.as_bytes()).unwrap_or_default();
        for name in want {
            assert!(found.contains(name.as_bytes()), "{name} in {src}");
        }
    }

    #[test]
    fn cuda_template_scope_ends_before_launch() {
        let src = "template<class T> __global__ void __launch_bounds__(128) sum(T x) {}\nvoid run() { sum<float><<<1,2>>>(0); }";
        let scopes = super::scopes("sum.cu", "C++", src.as_bytes()).unwrap();
        let bound = |at| super::binds(&scopes, super::At::Byte(at), "T", false);
        assert!(bound(src.find("T x").unwrap()));
        assert!(!bound(src.find("sum<float>").unwrap()));
    }

    #[test]
    fn candidates_come_from_type_parameter_positions_only() {
        // Parameter lists, comparisons and plain declarations never trigger a parse.
        assert!(candidates("Java", b"class A { void f(B b, C c) { if (x < y) g(); } }").is_none());
        has(
            "Java",
            "class Box<T> { <K, V extends Base> V f(K k) {} }",
            &["T", "K", "V"],
        );
        has("C++", "template <typename T, class U> T f();", &["T", "U"]);
        has("Go", "func (q *Queue[K, V]) Push(k K, v V) {}", &["K", "V"]);
        has("Kotlin", "class Box<out T>(val x: T)", &["T"]);
        has("Scala", "trait Repo[+T, -U]", &["T", "U"]);
        assert!(candidates("Python", b"def f(x: int) -> int: ...").is_none());
        // Lists and subscripts bind nothing.
        assert!(candidates(
            "Python",
            b"xs = [1]\ndef f(m: dict[str, int]): return m['k']"
        )
        .is_none());
        for src in [
            "def f[T](x: T): ...",
            "class Box [T]: ...",
            "type Pair[T] = tuple[T, T]",
        ] {
            assert_eq!(
                candidates("Python", src.as_bytes()),
                Some(Default::default()),
                "{src}"
            );
        }
        // Spaced and multi-line lists still yield their names.
        has(
            "TypeScript",
            "function f<\n  T extends X,\n  U,\n>(t: T) {}",
            &["T", "U"],
        );
        has("Java", "class Box< T > {}", &["T"]);
        has(
            "C++",
            "template < class T, typename U > T f();",
            &["T", "U"],
        );
        assert_eq!(
            candidates("Python", b"T = TypeVar('T')"),
            Some(Default::default())
        );
    }
}
