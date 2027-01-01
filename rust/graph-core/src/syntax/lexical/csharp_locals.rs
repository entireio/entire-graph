//! Local receiver facts from the C# lexical walk. All positions are file bytes.
use super::*;

#[derive(Default)]
pub(super) struct LocalFacts {
    /// Declarations including loop variables, retained until the walk ends.
    typed: Vec<Typed>,
    writes: Vec<Write>,
    callbacks: Callbacks,
    // Only the repeated part of a loop can carry a write back to an earlier read.
    repeated: Vec<Range<usize>>,
    // Method name -> enclosing type start and declaration start.
    methods: HashMap<String, Vec<(usize, usize)>>,
    // Only plain assignments directly in the declaring block replace
    // the reaching value. Other writes may run conditionally.
    direct: HashMap<usize, usize>,
    type_parameters: HashMap<String, Vec<Range<usize>>>,
    globals: Option<(Range<usize>, usize)>,
    results: HashMap<usize, String>,
    /// Locals sorted by start position and indexed by scope.
    locals: (Vec<TypedLocal>, Spans),

    loop_statements: HashSet<usize>,
    arguments: HashMap<usize, usize>,
    parameters: HashMap<usize, (usize, usize, usize)>,
}

// A closure captures a variable, not the value at its source position.
// Keep the body and its possible execution sites separate. The lexical
// walk visits parents first, so no upward tree walks are needed.
#[derive(Default)]
struct Callbacks {
    bodies: Vec<Range<usize>>,
    bindings: HashMap<usize, (String, usize)>,
    // The RHS can itself be a delegate name. Follow these copies until
    // the name is called, escapes, or has no further uses in its scope.
    references: HashMap<String, Vec<usize>>,
    targets: HashSet<usize>,
    calls: HashMap<usize, Execution>,
    blocks: HashMap<usize, usize>,
    functions: HashSet<usize>,
}

#[derive(Clone, Copy)]
struct Execution {
    at: usize,
    after: usize,
    // An escaped callback may also run later, after another assignment.
    escapes: bool,
}

fn callback_value(mut value: Node) -> Node {
    while matches!(value.ty(), b"parenthesized_expression" | b"cast_expression") {
        let Some(inner) = value.children().into_iter().rfind(|n| n.ty() != b"comment") else {
            break;
        };
        value = inner;
    }
    value
}

impl Callbacks {
    fn bind(&mut self, target: Node, value: Node, source: &str) {
        let value = callback_value(value);
        if matches!(
            value.ty(),
            b"lambda_expression" | b"anonymous_method_expression" | b"identifier"
        ) {
            if let Some(name) = csharp_name(target, source) {
                self.bindings
                    .insert(value.start(), (name.to_owned(), target.start()));
            }
        }
    }

    fn call(&mut self, value: Node, after: usize, escapes: bool, source: &str) {
        let mut value = callback_value(value);
        if !escapes
            && matches!(
                value.ty(),
                b"member_access_expression" | b"conditional_access_expression"
            )
        {
            let member = value
                .field(b"name")
                .or_else(|| value.child(b"member_binding_expression")?.field(b"name"));
            if member.and_then(|n| csharp_name(n, source)) != Some("Invoke") {
                return;
            }
            let Some(receiver) = value
                .field(b"expression")
                .or_else(|| value.field(b"condition"))
            else {
                return;
            };
            value = callback_value(receiver);
        }
        let site = Execution {
            at: value.start(),
            after,
            escapes,
        };
        self.calls.insert(value.start(), site);
    }
}

struct Write {
    at: usize,
    after: usize,
    name: String,
    made: Option<String>,
}

impl Write {
    fn unknown(at: usize, after: usize, name: String) -> Self {
        Self {
            at,
            after,
            name,
            made: None,
        }
    }
}

// A path from a constructor, with an argument count for calls and none
// for fields. Keep each step so unrelated return types cannot participate.
type Chain = (String, Vec<(String, Option<usize>)>);

/// A C# local during one interval between writes. An empty type still
/// shadows another declaration of the same name.
pub(crate) struct TypedLocal {
    /// Where it is visible.
    pub(crate) span: Range<usize>,
    pub(crate) name: String,
    /// Spelled with its number of type arguments, as in ``Policy`1``.
    pub(crate) ty: String,
    /// The static receiver when a construction refined it. Defaults and
    /// overload selection belong to this declaration.
    declared: Option<String>,
    /// Of a `foreach` variable, the collection type that has to be the
    /// standard one, spelled the same way.
    pub(crate) collection: Option<String>,
    pub(crate) chain: Option<Chain>,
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
    unknown_initial: bool,
    /// Bare initializer call: method name, argument count and call site.
    factory: Option<(String, usize, usize)>,
    /// The type it constructs its first value with, as in `new X()`.
    made: Option<String>,
    chain: Option<Chain>,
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

    pub(crate) fn method_result(&self, start: usize) -> Option<&str> {
        self.csharp.results.get(&start).map(String::as_str)
    }

    pub(crate) fn parameter_counts(&self, start: usize) -> Option<(usize, usize)> {
        self.csharp
            .parameters
            .get(&start)
            .map(|&(least, most, _)| (least, most))
    }

    pub(crate) fn parameter_arity(&self, start: usize) -> Option<usize> {
        self.csharp
            .parameters
            .get(&start)
            .map(|&(_, _, arity)| arity)
    }

    pub(crate) fn declared_receiver(&self, name: &str, at: usize) -> Option<&str> {
        let (locals, spans) = &self.csharp.locals;
        let i = spans.around(at).find(|&i| locals[i].name == name)?;
        locals[i].declared.as_deref()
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
        self.csharp.callbacks = Callbacks::default();
        self.csharp.repeated = Vec::new();
        self.csharp.methods = HashMap::new();
        self.csharp.direct = HashMap::new();
        self.csharp.type_parameters = HashMap::new();
    }
}

// A parameter list may end in a params array. Its elements do not set
// an upper bound. An extension method needs a separate receiver lookup.
fn parameter_counts(method: Node, source: &str) -> Option<(usize, usize, usize)> {
    let list = method.field(b"parameters")?;
    if csharp_extension(method, source) {
        return None;
    }
    let (mut least, mut most) = (0, 0);
    for node in list.all_children() {
        match node.ty() {
            b"params" => return Some((least, usize::MAX, most + 1)),
            b"parameter" => {
                let parts = node.all_children();
                if parts.iter().any(|c| {
                    c.ty() == b"params"
                        || c.ty() == b"modifier" && source.get(c.start()..c.end()) == Some("params")
                }) {
                    return Some((least, usize::MAX, most + 1));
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
    Some((least, most, most))
}

fn argument_count(list: Node) -> Option<usize> {
    let children = list.children();
    (!children.iter().any(|c| c.ty() == b"ERROR"))
        .then(|| children.iter().filter(|c| c.ty() == b"argument").count())
}

fn constructed_chain(mut node: Node, source: &str) -> Option<Chain> {
    let mut steps = Vec::new();
    while steps.len() < 32 {
        let count = if node.ty() == b"invocation_expression" {
            let count = argument_count(node.field(b"arguments")?)?;
            node = node.field(b"function")?;
            Some(count)
        } else {
            None
        };
        if node.ty() != b"member_access_expression" {
            return None;
        }
        steps.push((csharp_name(node.field(b"name")?, source)?.to_owned(), count));
        node = node.field(b"expression")?;
        if node.ty() == b"object_creation_expression" {
            steps.reverse();
            return Some((csharp_made(node, source).0?, steps));
        }
    }
    None
}

// Record the variables a node declares with a type, and the values given
// to a plain name.
pub(super) fn csharp_typed(n: Node, block: &Range<usize>, out: &mut Scopes, source: &str) {
    let name = |n: Node| csharp_name(n, source).unwrap_or_default().to_owned();
    // The initializer of a for loop and the collection of a foreach
    // execute once. Conditions, updates and bodies can execute again.
    let repeat = match n.ty() {
        b"while_statement" | b"do_statement" => Some(n.start()),
        b"for_statement" => n
            .all_children()
            .into_iter()
            .find(|c| c.ty() == b";")
            .map(|c| c.end()),
        b"foreach_statement" => n.field(b"body").map(|body| body.start()),
        _ => None,
    };
    if let Some(start) = repeat {
        out.csharp.repeated.push(start..n.end());
    }
    let callbacks = &mut out.csharp.callbacks;
    let local = match n.ty() {
        b"lambda_expression" | b"anonymous_method_expression" | b"local_function_statement" => {
            if n.ty() == b"local_function_statement" {
                if let Some(id) = name_of(n) {
                    callbacks.functions.insert(n.start());
                    callbacks.targets.insert(id.start());
                    callbacks.bindings.insert(n.start(), (name(id), id.start()));
                }
            }
            callbacks.bodies.push(n.start()..n.end());
            if let Some(body) = n.child(b"block") {
                callbacks.blocks.insert(n.start(), body.start());
            }
            return;
        }
        b"identifier" => {
            callbacks
                .references
                .entry(name(n))
                .or_default()
                .push(n.start());
            return;
        }
        b"member_access_expression" | b"member_binding_expression" => {
            // The name to the right of a dot cannot refer to a local delegate.
            if let Some(id) = n.field(b"name") {
                callbacks.targets.insert(id.start());
            }
            return;
        }
        b"invocation_expression" => {
            if let Some(function) = n.field(b"function") {
                callbacks.call(function, n.end(), false, source);
            }
            return;
        }
        b"compilation_unit" => {
            if let Some(last) = n
                .children()
                .into_iter()
                .rev()
                .find(|c| c.ty() == b"global_statement")
            {
                out.csharp.globals = Some((block.clone(), last.end()));
            }
            return;
        }
        b"type_parameter" => {
            if let Some(id) = name_of(n) {
                out.csharp
                    .type_parameters
                    .entry(name(id))
                    .or_default()
                    .push(block.clone());
            }
            return;
        }
        b"block" => {
            for stmt in n
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"expression_statement")
            {
                for expr in stmt
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"assignment_expression")
                {
                    if expr.all_children().iter().any(|c| c.ty() == b"=") {
                        out.csharp.direct.insert(expr.start(), n.start());
                    }
                }
            }
            return;
        }
        b"argument_list" => {
            // A ref/out passes a location. The callee cannot replace its
            // value until all arguments (including nested calls) have run.
            for arg in n.children().into_iter().filter(|a| a.ty() == b"argument") {
                if let Some(value) = arg.children().into_iter().rfind(|c| c.ty() != b"comment") {
                    out.csharp.callbacks.call(value, n.end(), true, source);
                }
                let parts = arg.all_children();
                if parts.iter().any(|c| matches!(c.ty(), b"ref" | b"out")) {
                    // Only the expression, never a named argument's label.
                    if let Some(target) = arg.children().into_iter().rfind(|c| c.ty() != b"comment")
                    {
                        csharp_targets(target, n.end(), out, source);
                    }
                }
            }
            if let Some(count) = argument_count(n) {
                out.csharp.arguments.insert(n.start(), count);
            }
            return;
        }
        b"method_declaration" => {
            if let Some(id) = n.field(b"name") {
                out.csharp
                    .methods
                    .entry(name(id))
                    .or_default()
                    .push((block.start, n.start()));
            }
            if let Some(ty) = n
                .field(b"returns")
                .or_else(|| n.field(b"type"))
                .and_then(|ty| csharp_held(ty, source).0)
            {
                out.csharp.results.insert(n.start(), ty);
            }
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
                    if n.all_children().iter().any(|c| c.ty() == b"=") {
                        callbacks.targets.insert(left.start());
                        callbacks.bind(left, right, source);
                    }
                    if right.ty() != b"null_literal" {
                        let made = csharp_made(right, source).0;
                        out.csharp.writes.push(Write {
                            at: left.start(),
                            after: n.end(),
                            name: name(left),
                            made,
                        });
                    }
                } else {
                    csharp_targets(left, n.end(), out, source);
                }
            }
            return;
        }
        // `ref r`, through which anything can be written.
        b"ref_expression" => return csharp_targets(n, n.end(), out, source),
        _ => return,
    };
    // `foreach ((a, b) in ...)` has no type of its own.
    if n.ty() == b"foreach_statement" {
        if let Some(left) = n.field(b"left").filter(|l| l.ty() != b"identifier") {
            return csharp_targets(left, left.end(), out, source);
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
            unknown_initial: false,
            factory: None,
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
                callbacks.targets.insert(declared.start());
                if let Some(v) = value {
                    callbacks.bind(declared, v, source);
                }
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
                    unknown_initial: made.is_none()
                        && value.is_some_and(|v| v.ty() != b"null_literal"),
                    made,
                    factory: value
                        .filter(|v| implicit && v.ty() == b"invocation_expression")
                        .and_then(|v| {
                            let function =
                                v.field(b"function").filter(|f| f.ty() == b"identifier")?;
                            Some((
                                name(function),
                                argument_count(v.field(b"arguments")?)?,
                                v.start(),
                            ))
                        }),
                    chain: value
                        .filter(|_| implicit)
                        .and_then(|v| constructed_chain(v, source)),
                });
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
fn csharp_targets(n: Node, after: usize, out: &mut Scopes, source: &str) {
    let mut pending = vec![n];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"identifier" => {
                let name = csharp_name(n, source).unwrap_or_default().to_owned();
                out.csharp
                    .writes
                    .push(Write::unknown(n.start(), after, name));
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

// Infer var from the declaration that an unqualified call can reach.
// A local hides the method, and overloads must agree on the result.
fn factory_result<'a>(
    out: &'a Scopes,
    (name, count, at): &(String, usize, usize),
) -> Option<&'a str> {
    let methods = out.csharp.methods.get(name)?;
    if out.declares_local(name, *at) {
        return None;
    }
    let owner = out.enclosing(*at).next()?;
    let mut found = None;
    for &(container, start) in methods {
        if container != owner.span.start {
            continue;
        }
        let (least, most) = out.parameter_counts(start)?;
        if !(least..=most).contains(count) {
            continue;
        }
        let result = out.method_result(start)?;
        if found.is_some_and(|ty| ty != result)
            || out
                .csharp
                .type_parameters
                .get(result)
                .is_some_and(|ranges| ranges.iter().any(|r| r.contains(&start)))
        {
            return None;
        }
        found = Some(result);
    }
    found
}

// No value yet, an unknown value, or a specific construction. Conditional
// writes retain a refinement only if all non-null values agree.
fn merge_write<'a>(
    value: Option<Option<&'a str>>,
    next: Option<&'a str>,
    direct: bool,
) -> Option<&'a str> {
    if direct || value.is_none() || value == Some(next) {
        next
    } else {
        None
    }
}

// Bind writes by lexical declaration before splitting the visible range.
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
    let callbacks = &out.csharp.callbacks;
    let bodies = Spans::new(callbacks.bodies.iter().cloned());
    let captured_by = |i: usize, at| {
        let local = &out.csharp.typed[i];
        bodies
            .around(at)
            .next()
            .filter(|&j| local.span.start < callbacks.bodies[j].start)
    };
    let types: HashSet<_> = out
        .containers
        .iter()
        .map(|c| (c.span.start, c.span.end))
        .collect();
    // A straight-line reassignment ends the lifetime of a delegate copy.
    // Keep conditional replacements as alternatives, just like receiver writes.
    let mut replacements: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for w in &out.csharp.writes {
        if let Some(i) = read(&w.name, w.at) {
            if out.csharp.direct.get(&w.at) == Some(&out.csharp.typed[i].span.start) {
                replacements.entry(i).or_default().push((w.at, w.after));
            }
        }
    }
    // Only a local copy can postpone an effect
    // until a later, known call. A field, event, initializer or return can
    // expose the delegate to callers we cannot see.
    let uses: Vec<_> = callbacks
        .bodies
        .iter()
        .map(|body| {
            let mut pending = vec![body.start];
            let mut seen = HashSet::new();
            let mut sites = Vec::new();
            while let Some(at) = pending.pop() {
                if !seen.insert(at) {
                    continue;
                }
                if let Some(&site) = callbacks.calls.get(&at) {
                    sites.push(site);
                    continue;
                }
                if let Some((name, target)) = callbacks.bindings.get(&at) {
                    let scope = around(name, *target);
                    let local = read(name, *target).filter(|&i| {
                        let t = &out.csharp.typed[i];
                        t.local && !types.contains(&(t.span.start, t.span.end))
                    });
                    if local.is_some() || callbacks.functions.contains(&at) {
                        let end = local.and_then(|i| replacements.get(&i)).and_then(|writes| {
                            writes
                                .iter()
                                .find(|(start, _)| start > target)
                                .map(|&(_, end)| end)
                        });
                        for &pos in callbacks.references.get(name).into_iter().flatten() {
                            if callbacks.targets.contains(&pos) || around(name, pos) != scope {
                                continue;
                            }
                            // A deferred reference can precede its binding in source.
                            if local.is_some()
                                && bodies.around(pos).next() == bodies.around(*target).next()
                                && (pos < *target || end.is_some_and(|end| pos >= end))
                            {
                                continue;
                            }
                            pending.push(pos);
                        }
                        continue;
                    }
                }
                // Use the end of an anonymous body so its own write is not
                // mistaken for an invocation inside that same callback.
                sites.push(Execution {
                    at,
                    after: if at == body.start { body.end } else { at },
                    escapes: true,
                });
            }
            sites
        })
        .collect();
    // Follow calls out through enclosing callbacks. Merely declaring a
    // callback (even one that calls another writer) does not run it.
    let executions = |i: usize, body: usize| {
        let mut pending = vec![(body, false)];
        let mut seen = HashSet::new();
        let mut sites = Vec::new();
        while let Some((j, escaped)) = pending.pop() {
            if !seen.insert((j, escaped)) {
                continue;
            }
            for mut site in uses[j].iter().copied() {
                site.escapes |= escaped;
                let parent = bodies.around(site.after.saturating_sub(1)).find(|&p| {
                    p != j && out.csharp.typed[i].span.start < callbacks.bodies[p].start
                });
                if let Some(parent) = parent {
                    pending.push((parent, site.escapes));
                }
                sites.push((parent, site));
            }
        }
        sites
    };
    let mut captures: HashMap<usize, HashSet<usize>> = HashMap::new();
    for (name, positions) in &callbacks.references {
        for &at in positions {
            if let Some(i) = read(name, at) {
                if let Some(j) = captured_by(i, at) {
                    captures.entry(i).or_default().insert(j);
                }
            }
        }
    }
    let repeated = Spans::new(out.csharp.repeated.iter().cloned());
    let mut writes: HashMap<usize, Vec<(usize, &Write, bool)>> = HashMap::new();
    let mut inside: HashMap<(usize, usize), Vec<(usize, &Write)>> = HashMap::new();
    for w in &out.csharp.writes {
        if let Some(i) = read(&w.name, w.at) {
            // A write can also reach the next iteration of every enclosing
            // loop that does not recreate this local. Merge at the outermost
            // such entry, preserving the narrower value before the loop.
            let local = &out.csharp.typed[i];
            let reaching = |at, end, start| {
                repeated
                    .around(at)
                    .map(|j| &out.csharp.repeated[j])
                    .filter(|r| start < r.start && r.end <= local.span.end)
                    .last()
                    .map_or(end, |r| r.start)
            };
            if let Some(body) = captured_by(i, w.at) {
                // A captured write has two visibility intervals. Reads in
                // this body see it after its RHS, callers after invocation.
                let after = reaching(w.at, w.after, callbacks.bodies[body].start);
                inside.entry((i, body)).or_default().push((after, w));
                for (parent, site) in executions(i, body) {
                    if let Some(j) = parent {
                        let after = reaching(site.after - 1, site.after, callbacks.bodies[j].start);
                        inside.entry((i, j)).or_default().push((after, w));
                    } else {
                        let after = reaching(site.after - 1, site.after, local.span.start);
                        writes.entry(i).or_default().push((after, w, site.escapes));
                    }
                }
            } else {
                let after = reaching(w.at, w.after, local.span.start);
                writes.entry(i).or_default().push((after, w, false));
            }
        }
    }
    let mut locals = Vec::new();
    for (i, t) in out.csharp.typed.iter().enumerate() {
        if !t.local || types.contains(&(t.span.start, t.span.end)) {
            continue;
        }
        let mut span = t.span.clone();
        if let Some((root, end)) = &out.csharp.globals {
            if span == *root {
                span.end = *end;
            }
        }
        let mut collection = None;
        let declared = if let Some((held, at)) = &t.each {
            let held = read(held, *at).map(|index| &out.csharp.typed[index]);
            collection = held.and_then(|h| h.ty.clone());
            held.and_then(|h| h.element.as_deref())
        } else {
            t.ty.as_deref()
                .or_else(|| factory_result(out, t.factory.as_ref()?))
        };
        let mut emit = |span: Range<usize>, made: Option<&str>, chain: Option<Chain>| {
            if span.is_empty() {
                return;
            }
            let ty = made.or(declared).unwrap_or_default();
            let generic = out
                .csharp
                .type_parameters
                .get(ty)
                .is_some_and(|scopes| scopes.iter().any(|s| s.contains(&t.span.start)));
            let ty = if generic || ty.is_empty() {
                String::new()
            } else if ty.contains('`') {
                ty.to_owned()
            } else {
                format!("{ty}`0")
            };
            locals.push(TypedLocal {
                span,
                name: t.name.clone(),
                ty,
                declared: declared
                    .filter(|d| made.is_some_and(|m| m != *d))
                    .map(str::to_owned),
                collection: collection.clone(),
                chain,
            });
        };
        // None means no non-null value yet. Some(None) means the value
        // is unknown, so a conditional construction cannot refine it.
        let mut value = t
            .made
            .as_deref()
            .map(Some)
            .or(t.unknown_initial.then_some(None));
        let mut chain = t.chain.clone();
        let initial = value;
        let mut transitions = Vec::new();
        let mut escaped = None;
        if let Some(changes) = writes.get_mut(&i) {
            changes.sort_by_key(|&(after, _, _)| after);
            for &(after, w, escapes) in changes.iter() {
                let next = w.made.as_deref();
                if escapes {
                    escaped = Some(merge_write(escaped, next, false));
                }
                let direct = out.csharp.direct.get(&w.at) == Some(&t.span.start);
                let mut merged = merge_write(value, next, direct);
                if let Some(later) = escaped {
                    merged = merge_write(Some(merged), later, false);
                }
                if value != Some(merged) || chain.is_some() {
                    emit(
                        span.start..after.min(span.end),
                        value.flatten(),
                        chain.take(),
                    );
                    transitions.push((after, merged));
                    span.start = after;
                    value = Some(merged);
                }
            }
        }
        emit(span, value.flatten(), chain);
        // A read in a callback can see a write after its definition,
        // including one made by a previous invocation. Shadow only this
        // body when the intervening writes can change its receiver.
        if let Some(bodies) = captures.get(&i) {
            for &j in bodies {
                let body = &callbacks.bodies[j];
                let mut from = body.start;
                let mut to = body.end;
                let mut called = false;
                for (parent, site) in executions(i, j) {
                    if parent.is_some() {
                        continue;
                    }
                    called = true;
                    from = from.min(site.at);
                    to = to.max(if site.escapes { t.span.end } else { site.after });
                }
                if !called {
                    to = t.span.end;
                }
                // The last call's own writes occur after its entry. A
                // previous invocation can still affect the next entry.
                let start = transitions.partition_point(|&(after, _)| after < from);
                let uncertain = transitions.get(start).is_some_and(|&(after, _)| after < to);
                let mut entry = if uncertain {
                    Some(None)
                } else {
                    transitions[..start].last().map(|&(_, ty)| ty).or(initial)
                };
                let mut cursor = uncertain.then_some(body.start);
                if let Some(changes) = inside.get_mut(&(i, j)) {
                    changes.sort_by_key(|&(after, _)| after);
                    for &(after, w) in changes.iter() {
                        let direct = callbacks
                            .blocks
                            .get(&body.start)
                            .is_some_and(|block| out.csharp.direct.get(&w.at) == Some(block));
                        let next = merge_write(entry, w.made.as_deref(), direct);
                        if let Some(prev) = cursor.replace(after) {
                            emit(prev..after, entry.flatten(), None);
                        }
                        entry = Some(next);
                    }
                }
                if let Some(prev) = cursor {
                    emit(prev..body.end, entry.flatten(), None);
                }
            }
        }
    }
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
