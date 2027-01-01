//! Local receiver facts from the C# lexical walk. All positions are file bytes.
use super::*;

#[derive(Default)]
pub(super) struct LocalFacts {
    /// Declarations including loop variables, retained until the walk ends.
    typed: Vec<Typed>,
    /// Writes to a plain name, with the position, name and type
    /// it constructs, if any.
    writes: Vec<(usize, String, Option<String>)>,
    /// Locals sorted by start position and indexed by scope.
    locals: (Vec<TypedLocal>, Spans),

    loop_statements: HashSet<usize>,
    arguments: HashMap<usize, usize>,
    parameters: HashMap<usize, (usize, usize)>,
}

/// A C# local whose type is known.
pub(crate) struct TypedLocal {
    /// Where it is visible.
    pub(crate) span: Range<usize>,
    pub(crate) name: String,
    /// Spelled with its number of type arguments, as in ``Policy`1``.
    pub(crate) ty: String,
    /// Of a `foreach` variable, the collection type that has to be the
    /// standard one, spelled the same way.
    pub(crate) collection: Option<String>,
    pub(crate) chain: Option<(String, String)>,
}

/// A C# variable and what its declaration says of its type.
struct Typed {
    /// As in `decls`.
    span: Range<usize>,
    name: String,
    /// Declared by a `foreach` or as a local, not as a parameter or field.
    local: bool,
    /// The type it names, with the number of its type arguments.
    ty: Option<String>,
    /// The type it constructs its first value with, as in `new X()`.
    made: Option<String>,
    chain: Option<(String, String)>,
    /// The type of what it holds, for an array or a standard collection.
    element: Option<String>,
    /// Of `foreach (var x in xs)`, `xs` and where it is read.
    each: Option<(String, usize)>,
}

impl Scopes {
    /// A receiver may follow a closing parenthesis at the start of
    /// the single statement that forms a foreach body.
    pub(crate) fn foreach_statement_at(&self, start: usize) -> bool {
        self.csharp.loop_statements.contains(&start)
    }

    pub(crate) fn argument_count(&self, open: usize) -> Option<usize> {
        self.csharp.arguments.get(&open).copied()
    }

    pub(crate) fn parameter_counts(&self, start: usize) -> Option<(usize, usize)> {
        self.csharp.parameters.get(&start).copied()
    }

    /// Locals visible in `span`, including unknown receivers that hide a
    /// different declaration. Each has the
    /// span it is visible in, outer declarations first.
    pub(crate) fn typed_locals(&self, span: &Range<usize>) -> Vec<&TypedLocal> {
        let (locals, spans) = &self.csharp.locals;
        let from = locals.partition_point(|l| l.span.start <= span.start);
        let to = locals.partition_point(|l| l.span.start < span.end);
        let mut found: Vec<_> = spans.around(span.start).collect();
        found.reverse();
        found.extend(from..to.max(from));
        found.into_iter().map(|i| &locals[i]).collect()
    }

    pub(super) fn finish_locals(&mut self) {
        self.csharp.locals = csharp_locals(self);
        self.csharp.typed = Vec::new();
        self.csharp.writes = Vec::new();
    }
}

// A parameter list may end in a params array. Its elements do not set
// an upper bound. An extension method needs a separate receiver lookup.
fn parameter_counts(method: Node, source: &str) -> Option<(usize, usize)> {
    let list = method.field(b"parameters")?;
    if csharp_extension(method, source) {
        return None;
    }
    let (mut least, mut most) = (0, 0);
    for node in list.all_children() {
        match node.ty() {
            b"params" => return Some((least, usize::MAX)),
            b"parameter" => {
                let parts = node.all_children();
                if parts.iter().any(|c| {
                    c.ty() == b"params"
                        || c.ty() == b"modifier" && source.get(c.start()..c.end()) == Some("params")
                }) {
                    return Some((least, usize::MAX));
                }
                most += 1;
                if !parts
                    .iter()
                    .any(|c| matches!(c.ty(), b"=" | b"equals_value_clause"))
                {
                    least += 1;
                }
            }
            b"ERROR" => return None,
            _ => {}
        }
    }
    Some((least, most))
}

// If a constructor is followed by member access, its result is not
// necessarily the value stored. Keep the outer call for return-type lookup.
fn constructed_chain(value: Node, source: &str) -> Option<(String, String)> {
    let mut node = value;
    let mut last = None;
    loop {
        match node.ty() {
            b"invocation_expression" => node = node.field(b"function")?,
            b"member_access_expression" => {
                if last.is_none() {
                    last = csharp_name(node.field(b"name")?, source).map(str::to_owned);
                }
                node = node.field(b"expression")?;
            }
            b"object_creation_expression" => return Some((csharp_made(node, source).0?, last?)),
            _ => return None,
        }
    }
}

// Record the variables a node declares with a type, and the values given
// to a plain name.
pub(super) fn csharp_typed(n: Node, block: &Range<usize>, out: &mut Scopes, source: &str) {
    let name = |n: Node| csharp_name(n, source).unwrap_or_default().to_owned();
    let local = match n.ty() {
        b"argument_list" => {
            let children = n.children();
            if !children.iter().any(|c| c.ty() == b"ERROR") {
                let count = children.iter().filter(|c| c.ty() == b"argument").count();
                out.csharp.arguments.insert(n.start(), count);
            }
            return;
        }
        b"method_declaration" => {
            if let Some(counts) = parameter_counts(n, source) {
                out.csharp.parameters.insert(n.start(), counts);
            }
            return;
        }
        b"foreach_statement" | b"variable_declaration" => true,
        b"parameter" => false,
        b"assignment_expression" => {
            if let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) {
                if left.ty() == b"identifier" {
                    if right.ty() != b"null_literal" {
                        let made = csharp_made(right, source).0;
                        out.csharp.writes.push((left.start(), name(left), made));
                    }
                } else {
                    csharp_targets(left, out, source);
                }
            }
            return;
        }
        b"argument" => {
            let passed = n.all_children();
            if passed.iter().any(|c| matches!(c.ty(), b"ref" | b"out")) {
                // The one before a colon names the parameter.
                if let Some(to) = passed.iter().rfind(|c| c.ty() == b"identifier") {
                    out.csharp.writes.push((to.start(), name(*to), None));
                }
            }
            return;
        }
        // `ref r`, through which anything can be written.
        b"ref_expression" => return csharp_targets(n, out, source),
        _ => return,
    };
    // `foreach ((a, b) in ...)` has no type of its own.
    if n.ty() == b"foreach_statement" {
        if let Some(left) = n.field(b"left").filter(|l| l.ty() != b"identifier") {
            return csharp_targets(left, out, source);
        }
    }
    let Some(ty) = n.field(b"type") else { return };
    let (named, element) = csharp_held(ty, source);
    let mut add = |span: Range<usize>, node: Node, each: Option<(String, usize)>| {
        out.csharp.typed.push(Typed {
            span,
            name: name(node),
            local,
            ty: named.clone(),
            made: None,
            chain: None,
            element: element.clone(),
            each,
        });
    };
    match n.ty() {
        b"foreach_statement" => {
            let Some(left) = n.field(b"left") else { return };
            if let Some(body) = n
                .children()
                .into_iter()
                .find(|c| c.ty() == b"expression_statement")
            {
                out.csharp.loop_statements.insert(body.start());
            }
            let each = (ty.ty() == b"implicit_type")
                .then(|| n.field(b"right"))
                .flatten()
                .map(|r| match r.ty() {
                    b"identifier" => (name(r), r.start()),
                    _ => Default::default(),
                });
            add(n.start()..n.end(), left, each);
        }
        b"variable_declaration" => {
            for d in n.children() {
                let Some(declared) = name_of(d).filter(|_| d.ty() == b"variable_declarator") else {
                    continue;
                };
                let value = d
                    .children()
                    .into_iter()
                    .find(|c| c.start() >= declared.end() && c.ty() != b"comment");
                let value = match value {
                    Some(v) if v.ty() == b"equals_value_clause" => v.children().into_iter().next(),
                    other => other,
                };
                let (made, held) = value.map_or((None, None), |v| csharp_made(v, source));
                let implicit = ty.ty() == b"implicit_type";
                // The static type of `var` is that of its first value.
                out.csharp.typed.push(Typed {
                    span: block.clone(),
                    name: name(declared),
                    local,
                    ty: if implicit {
                        made.clone()
                    } else {
                        named.clone()
                    },
                    element: if implicit { held } else { element.clone() },
                    each: None,
                    made,
                    chain: value
                        .filter(|_| implicit)
                        .and_then(|v| constructed_chain(v, source)),
                });
                let first = value.filter(|v| !matches!(v.ty(), b"null_literal"));
                if first.is_some_and(|v| v.ty() != b"object_creation_expression") {
                    out.csharp
                        .writes
                        .push((declared.start(), name(declared), None));
                }
            }
        }
        _ => {
            if let Some(declared) = name_of(n) {
                add(block.clone(), declared, None);
            }
        }
    }
}

// The names a deconstruction such as `(a, (b, _)) = ...` writes, each with
// a value of its own.
fn csharp_targets(n: Node, out: &mut Scopes, source: &str) {
    let mut pending = vec![n];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"identifier" => {
                let name = csharp_name(n, source).unwrap_or_default().to_owned();
                out.csharp.writes.push((n.start(), name, None));
            }
            b"tuple_expression"
            | b"tuple_pattern"
            | b"parenthesized_expression"
            | b"parenthesized_variable_designation"
            | b"ref_expression"
            | b"argument" => pending.extend(n.children()),
            _ => {}
        }
    }
}

// The type `new X()` constructs, and that of the elements it holds.
fn csharp_made(value: Node, source: &str) -> (Option<String>, Option<String>) {
    if value.ty() != b"object_creation_expression" {
        return (None, None);
    }
    value
        .field(b"type")
        .map_or((None, None), |ty| csharp_held(ty, source))
}

// The locals whose type is known (see `Scopes::typed_locals`). A local that
// only ever holds what `new X()` constructs is an `X`, however it is
// declared: a call on it runs the member `X` has. Any other local has its
// declared type.
fn csharp_locals(out: &Scopes) -> (Vec<TypedLocal>, Spans) {
    let mut names: HashMap<&str, Vec<Range<usize>>> = HashMap::new();
    for (span, name) in &out.decls {
        names.entry(name).or_default().push(span.clone());
    }
    let decls: HashMap<&str, (Spans, Vec<Range<usize>>)> = names
        .into_iter()
        .map(|(name, spans)| (name, (Spans::new(spans.iter().cloned()), spans)))
        .collect();
    // The innermost declaration of a name around `at`.
    let around = |name: &str, at: usize| {
        let (index, spans) = decls.get(name)?;
        index.around(at).next().map(|i| &spans[i])
    };
    let mut typed: HashMap<(&str, usize, usize), Vec<usize>> = HashMap::new();
    for (i, t) in out.csharp.typed.iter().enumerate() {
        typed
            .entry((&t.name, t.span.start, t.span.end))
            .or_default()
            .push(i);
    }
    let read = |name: &str, at: usize| {
        let span = around(name, at)?;
        match typed.get(&(name, span.start, span.end))?.as_slice() {
            [i] => Some(*i),
            _ => None,
        }
    };
    let mut made: HashMap<usize, Option<&str>> = HashMap::new();
    for (i, t) in out.csharp.typed.iter().enumerate() {
        if let Some(ty) = &t.made {
            made.insert(i, Some(ty));
        }
    }
    for (at, name, ty) in &out.csharp.writes {
        if let Some(i) = read(name, *at) {
            made.entry(i)
                .and_modify(|held| *held = held.filter(|h| Some(*h) == ty.as_deref()))
                .or_insert(ty.as_deref());
        }
    }
    let types: HashSet<_> = out
        .containers
        .iter()
        .map(|c| (c.span.start, c.span.end))
        .collect();
    let mut locals: Vec<_> = out
        .csharp
        .typed
        .iter()
        .enumerate()
        .filter(|(_, t)| t.local && !types.contains(&(t.span.start, t.span.end)))
        .filter_map(|(i, t)| {
            let mut collection = None;
            let ty = match &t.each {
                Some((held, at)) => {
                    // Even an unknown element hides a field or a previous loop variable.
                    let held = read(held, *at).map(|index| &out.csharp.typed[index]);
                    collection = held.and_then(|h| h.ty.clone());
                    held.and_then(|h| h.element.as_deref()).unwrap_or_default()
                }
                None if t.chain.is_some() => "",
                None => made.get(&i).copied().flatten().or(t.ty.as_deref())?,
            };
            // A type parameter names no declared type.
            let ty = if around(ty, t.span.start).is_some() {
                ""
            } else {
                ty
            };
            let ty = match ty.is_empty() || ty.contains('`') {
                true => ty.to_owned(),
                false => format!("{ty}`0"),
            };
            Some(TypedLocal {
                span: t.span.clone(),
                name: t.name.clone(),
                ty,
                collection,
                chain: t.chain.clone(),
            })
        })
        .collect();
    locals.sort_by_key(|l| (l.span.start, std::cmp::Reverse(l.span.end)));
    let spans = Spans::new(locals.iter().map(|l| l.span.clone()));
    (locals, spans)
}

// The name of a written C# type, with the number of its type arguments if
// it has any, and that of the elements an array or a standard collection of
// that type holds.
fn csharp_held(ty: Node, source: &str) -> (Option<String>, Option<String>) {
    const COLLECTIONS: &[&str] = &[
        "List",
        "IList",
        "IEnumerable",
        "ICollection",
        "IReadOnlyList",
        "IReadOnlyCollection",
        "HashSet",
        "ISet",
        "SortedSet",
        "Queue",
        "Stack",
        "LinkedList",
        "ObservableCollection",
        "ConcurrentBag",
        "ConcurrentQueue",
        "ImmutableArray",
        "ImmutableList",
    ];
    let first = |n: Node| n.children().into_iter().find(|c| c.ty() != b"comment");
    match ty.ty() {
        b"identifier" => (csharp_name(ty, source).map(str::to_owned), None),
        b"qualified_name" => {
            let mut path = Vec::new();
            let rooted = csharp_base_segments(ty, source, &mut path);
            if !matches!(rooted, Some(Rooted::Here)) || path.is_empty() {
                return (None, None);
            }
            let mut name = path.join(".");
            let arity = csharp_type_arguments(ty);
            if arity > 0 {
                name.push_str(&format!("`{arity}"));
            }
            (Some(name), None)
        }
        b"nullable_type" => first(ty).map_or((None, None), |t| csharp_held(t, source)),
        b"array_type" => {
            let element = ty.field(b"type").or_else(|| first(ty));
            (None, element.and_then(|t| csharp_held(t, source).0))
        }
        b"generic_name" => {
            let name = first(ty).and_then(|n| csharp_name(n, source));
            let args = ty
                .children()
                .into_iter()
                .find(|c| c.ty() == b"type_argument_list")
                .into_iter()
                .flat_map(Node::children)
                .filter(|c| c.ty() != b"comment")
                .collect::<Vec<_>>();
            let element = match args.as_slice() {
                [arg] if name.is_some_and(|n| COLLECTIONS.contains(&n)) => {
                    csharp_held(*arg, source).0
                }
                _ => None,
            };
            let arity = csharp_type_arguments(ty);
            (name.map(|n| format!("{n}`{arity}")), element)
        }
        _ => (None, None),
    }
}

/// Ranges of a file, indexed by the offsets they contain.
#[derive(Default)]
struct Spans {
    /// By start: the range, its place in the list it was built from, and an
    /// earlier range that can still contain what follows.
    sorted: Vec<(Range<usize>, usize, Option<usize>)>,
}

impl Spans {
    fn new(ranges: impl IntoIterator<Item = Range<usize>>) -> Self {
        let mut sorted: Vec<_> = ranges
            .into_iter()
            .enumerate()
            .map(|(i, r)| (r, i, None))
            .collect();
        sorted.sort_by_key(|(r, i, _)| (r.start, std::cmp::Reverse(r.end), *i));
        let mut open: Vec<usize> = Vec::new();
        for i in 0..sorted.len() {
            let start = sorted[i].0.start;
            while open.last().is_some_and(|&o| sorted[o].0.end <= start) {
                open.pop();
            }
            sorted[i].2 = open.last().copied();
            open.push(i);
        }
        Self { sorted }
    }

    /// The places of the ranges around `at`, those that start last first.
    fn around(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        let mut next = self
            .sorted
            .partition_point(|(r, ..)| r.start <= at)
            .checked_sub(1);
        std::iter::from_fn(move || {
            while let Some(i) = next {
                let (range, place, outer) = &self.sorted[i];
                next = *outer;
                if range.contains(&at) {
                    return Some(*place);
                }
            }
            None
        })
    }
}
