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
    direct: HashMap<usize, Range<usize>>,
    type_parameters: HashMap<String, Vec<Range<usize>>>,
    globals: Option<(Range<usize>, usize)>,
    results: HashMap<usize, String>,
    /// Locals sorted by start position and indexed by scope.
    locals: Option<LocalTypes>,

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
    assignments: Vec<(String, usize, usize)>,
    initializers: HashSet<usize>,
    // End of a standalone invocation -> its enclosing block.
    standalone: HashMap<usize, usize>,
    // An iterator starts on enumeration. An async body runs up to its
    // first possible suspension before returning control to the caller.
    yields: Vec<usize>,
    suspensions: Vec<(usize, usize, Option<TaskOrigin>)>,
    initial_tasks: HashMap<usize, TaskOrigin>,
    // End of the invocation -> end of the await, including any adapters.
    awaited: HashMap<usize, usize>,
    discarded: HashSet<usize>,
    jumps: Vec<(usize, Jump)>,
    switches: Vec<Range<usize>>,
    calls: HashMap<usize, Execution>,
    blocks: HashMap<usize, usize>,
    functions: HashSet<usize>,
}

#[derive(Clone, Copy)]
enum Jump {
    Continue,
    Break,
    Return,
    Goto,
}

#[derive(Clone, Copy)]
struct Execution {
    // Every binding along the path to the callee is definite.
    definite: bool,
    at: usize,
    after: usize,
    // An escaped callback may also run later, after another assignment.
    escapes: bool,
}

// Neither parentheses nor the postfix null suppression operator evaluates
// a different value. Casts, prefix negation and increments are not transparent.
fn transparent(mut value: Node) -> Node {
    while value.ty() == b"parenthesized_expression"
        || (value.ty() == b"postfix_unary_expression"
            && value.all_children().iter().any(|c| c.ty() == b"!"))
    {
        let Some(inner) = value.children().into_iter().find(|n| n.ty() != b"comment") else {
            break;
        };
        value = inner;
    }
    value
}

enum TaskOrigin {
    Candidate(String, bool, usize),
    Local(String, usize),
}

// Keep the operation whose completion is observed separate from whether
// awaiting it may suspend. A scheduling option can force even a completed
// operation to yield. Only a Boolean configuration preserves readiness.
fn awaited_operation(mut value: Node, source: &str) -> (Node, bool) {
    let mut preserves_ready = true;
    value = transparent(value);
    while value.ty() == b"invocation_expression" {
        let (Some(member), Some(args)) = (value.field(b"function"), value.field(b"arguments"))
        else {
            break;
        };
        if member.ty() != b"member_access_expression" {
            break;
        }
        let Some(receiver) = member.field(b"expression") else {
            break;
        };
        match (
            member.field(b"name").and_then(|n| csharp_name(n, source)),
            argument_count(args),
        ) {
            (Some("ConfigureAwait"), Some(1)) => {
                preserves_ready &= args.child(b"argument").is_some_and(|arg| {
                    arg.children()
                        .into_iter()
                        .rfind(|n| n.ty() != b"comment")
                        .is_some_and(|n| transparent(n).ty() == b"boolean_literal")
                });
            }
            (Some("AsTask"), Some(0)) => {}
            _ => break,
        }
        value = transparent(receiver);
    }
    (value, preserves_ready)
}

// Keep the complete owner path. Even a single identifier can be an
// alias whose target is declared in another file.
fn task_origin(value: Node, source: &str) -> Option<TaskOrigin> {
    if value.ty() == b"identifier" {
        return Some(TaskOrigin::Local(
            csharp_name(value, source)?.to_owned(),
            value.start(),
        ));
    }
    let call = value.ty() == b"invocation_expression";
    let member = if call {
        value.field(b"function")?
    } else {
        value
    };
    if member.ty() != b"member_access_expression" {
        return None;
    }
    let name = member.field(b"name")?;
    let id = if name.ty() == b"generic_name" {
        name.child(b"identifier")?
    } else {
        name
    };
    match (call, csharp_name(id, source)?) {
        (false, "CompletedTask") => {}
        (true, "FromResult") if argument_count(value.field(b"arguments")?) == Some(1) => {}
        _ => return None,
    }
    let mut owner = member.field(b"expression")?;
    let mut path = Vec::new();
    // The longest framework owner has four segments. An alias may
    // substitute a type or any namespace prefix.
    while owner.ty() == b"member_access_expression" {
        if path.len() == 3 {
            return None;
        }
        let id = owner.field(b"name").filter(|n| n.ty() == b"identifier")?;
        path.push(csharp_name(id, source)?);
        owner = owner.field(b"expression")?;
    }
    let global = owner.ty() == b"alias_qualified_name"
        && owner.field(b"alias").and_then(csharp_keyword) == Some("global");
    let root = if global { owner.field(b"name")? } else { owner };
    if root.ty() != b"identifier" {
        return None;
    }
    path.push(csharp_name(root, source)?);
    path.reverse();
    Some(TaskOrigin::Candidate(path.join("."), global, owner.start()))
}

fn callback_value(value: Node) -> Node {
    let mut value = transparent(value);
    while value.ty() == b"cast_expression" {
        let Some(inner) = value.children().into_iter().rfind(|n| n.ty() != b"comment") else {
            break;
        };
        value = transparent(inner);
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
            definite: !escapes,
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

    pub(crate) fn local_types(&self) -> Option<&LocalTypes> {
        self.csharp.locals.as_ref()
    }

    pub(crate) fn resolve_locals(
        &self,
        framework: &dyn Fn(&str, bool, usize) -> bool,
    ) -> LocalTypes {
        csharp_locals(self, framework)
    }

    pub(super) fn finish_locals(&mut self) {
        // A projected file can be shared by inventories with different
        // global aliases. Bind task-dependent locals in the relation pass.
        let callbacks = &self.csharp.callbacks;
        if callbacks
            .suspensions
            .iter()
            .any(|(_, _, origin)| match origin {
                Some(TaskOrigin::Candidate(..)) => true,
                Some(TaskOrigin::Local(..)) => !callbacks.initial_tasks.is_empty(),
                None => false,
            })
        {
            return;
        }
        self.csharp.locals = Some(self.resolve_locals(&|_, _, _| false));
        self.csharp.typed = Vec::new();
        self.csharp.writes = Vec::new();
        self.csharp.callbacks = Callbacks::default();
        self.csharp.repeated = Vec::new();
        self.csharp.methods = HashMap::new();
        self.csharp.direct = HashMap::new();
        self.csharp.type_parameters = HashMap::new();
    }
}

pub(crate) struct LocalTypes(Vec<TypedLocal>, Spans);

impl LocalTypes {
    pub(crate) fn declared_receiver(&self, name: &str, at: usize) -> Option<&str> {
        let Self(locals, spans) = self;
        let i = spans.around(at).find(|&i| locals[i].name == name)?;
        locals[i].declared.as_deref()
    }

    /// Locals visible in `span`, including unknown receivers that hide a
    /// different declaration. Each has the
    /// span it is visible in, outer declarations first.
    pub(crate) fn typed_locals(&self, span: &Range<usize>) -> Vec<&TypedLocal> {
        let Self(locals, spans) = self;
        let from = locals.partition_point(|l| l.span.start <= span.start);
        let to = locals.partition_point(|l| l.span.start < span.end);
        let mut found: Vec<_> = spans.around(span.start).collect();
        found.reverse();
        found.extend(from..to.max(from));
        found.into_iter().map(|i| &locals[i]).collect()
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
        node = transparent(node.field(b"expression")?);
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
    if matches!(
        n.ty(),
        b"foreach_statement" | b"using_statement" | b"local_declaration_statement"
    ) && n.all_children().iter().any(|c| c.ty() == b"await")
    {
        // Async enumeration may suspend before the first iteration.
        // Async disposal happens on leaving the using scope.
        let resume = match n.ty() {
            b"foreach_statement" => n.field(b"body").map_or(n.end(), |body| body.start()),
            b"local_declaration_statement" => block.end,
            _ => n.end(),
        };
        callbacks.suspensions.push((n.start(), resume, None));
    }
    let local = match n.ty() {
        b"yield_statement" => {
            callbacks.yields.push(n.start());
            return;
        }
        b"await_expression" => {
            let mut origin = None;
            if let Some(value) = n.children().into_iter().find(|c| c.ty() != b"comment") {
                let (value, preserves_ready) = awaited_operation(value, source);
                if preserves_ready {
                    origin = task_origin(value, source);
                }
                if value.ty() == b"invocation_expression" {
                    callbacks.awaited.insert(value.end(), n.end());
                    if let Some(&scope) = callbacks.standalone.get(&n.end()) {
                        callbacks.standalone.insert(value.end(), scope);
                    }
                }
            }
            callbacks.suspensions.push((n.start(), n.end(), origin));
            return;
        }
        b"expression_statement" => {
            if let Some(call) = n.child(b"invocation_expression") {
                callbacks.discarded.insert(call.end());
            }
            return;
        }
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
            } else {
                // Treat an expression body as a single statement. Calls
                // nested in a conditional expression remain conditional.
                let expr = n
                    .field(b"body")
                    .or_else(|| n.child(b"arrow_expression_clause"));
                if let Some(expr) = expr.and_then(|e| {
                    if e.ty() == b"arrow_expression_clause" {
                        e.children().into_iter().find(|c| c.ty() != b"comment")
                    } else {
                        Some(e)
                    }
                }) {
                    callbacks.blocks.insert(n.start(), n.start());
                    match expr.ty() {
                        b"assignment_expression"
                            if expr.all_children().iter().any(|c| c.ty() == b"=") =>
                        {
                            out.csharp.direct.insert(expr.start(), n.start()..n.end());
                        }
                        b"invocation_expression" | b"await_expression" => {
                            callbacks.standalone.insert(expr.end(), n.start());
                        }
                        _ => {}
                    }
                }
            }
            return;
        }
        b"continue_statement" | b"break_statement" | b"return_statement" | b"goto_statement" => {
            let jump = match n.ty() {
                b"continue_statement" => Jump::Continue,
                b"break_statement" => Jump::Break,
                b"return_statement" => Jump::Return,
                _ => Jump::Goto,
            };
            callbacks.jumps.push((n.start(), jump));
            return;
        }
        b"switch_statement" => {
            callbacks.switches.push(n.start()..n.end());
            return;
        }
        b"binary_expression" | b"is_expression" | b"is_pattern_expression" => {
            // An equality or type test consumes the value without handing
            // it to a caller. Only exclude the operand itself, never a
            // nested call, assignment or pattern that binds another name.
            let comparison = n
                .all_children()
                .iter()
                .any(|c| matches!(c.ty(), b"==" | b"!="));
            let test = n.ty() == b"is_expression"
                || n.field(b"pattern").is_some_and(|p| {
                    let mut nodes = vec![p];
                    while let Some(node) = nodes.pop() {
                        if matches!(
                            node.ty(),
                            b"declaration_pattern" | b"var_pattern" | b"recursive_pattern"
                        ) {
                            return false;
                        }
                        nodes.extend(node.children());
                    }
                    true
                });
            if comparison || test {
                for operand in n.children() {
                    if operand.ty() == b"comment" {
                        continue;
                    }
                    let value = callback_value(operand);
                    if value.ty() == b"identifier" {
                        callbacks.targets.insert(value.start());
                    }
                    if !comparison {
                        break;
                    }
                }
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
                for expr in stmt.children() {
                    if matches!(expr.ty(), b"invocation_expression" | b"await_expression") {
                        callbacks.standalone.insert(expr.end(), n.start());
                    } else if expr.ty() == b"assignment_expression"
                        && expr.all_children().iter().any(|c| c.ty() == b"=")
                    {
                        out.csharp.direct.insert(expr.start(), n.start()..n.end());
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
        b"foreach_statement" => {
            let Some(body) = n.field(b"body") else { return };
            if body.ty() == b"expression_statement" {
                out.csharp.loop_statements.insert(body.start());
            }
            // In an incomplete deconstruction, a tuple expression can
            // contain bare targets alongside declarations. Only the bare
            // names may overwrite existing locals, after collection lookup.
            if let Some(left) = n.field(b"left").filter(|l| l.ty() == b"tuple_expression") {
                return csharp_targets(left, body.start(), out, source);
            }
            true
        }
        // The walk passes the body span down the iteration target,
        // including nested tuples. Each element shadows independently.
        b"declaration_expression" | b"tuple_pattern" if n.end() <= block.start => true,
        b"variable_declaration" => true,
        b"parameter" => false,
        b"assignment_expression" => {
            if let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) {
                if left.ty() == b"identifier" {
                    if n.all_children().iter().any(|c| c.ty() == b"=") {
                        callbacks.targets.insert(left.start());
                        callbacks.bind(left, right, source);
                        // Null also replaces a delegate, even though it cannot
                        // contribute a receiver type.
                        callbacks
                            .assignments
                            .push((name(left), left.start(), n.end()));
                    }
                    if right.ty() != b"null_literal" {
                        let made = csharp_made(transparent(right), source).0;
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
    let ty = n.field(b"type");
    if ty.is_none() && n.ty() != b"tuple_pattern" {
        return;
    }
    let implicit = ty.is_some_and(|t| t.ty() == b"implicit_type");
    let (named, element) = ty.map_or((None, None), |t| csharp_held(t, source));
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
            let Some(left) = n.field(b"left").filter(|l| l.ty() == b"identifier") else {
                return;
            };
            let Some(body) = n.field(b"body") else { return };
            let each = implicit
                .then(|| n.field(b"right"))
                .flatten()
                .map(transparent)
                .map(|r| match r.ty() {
                    b"identifier" => (name(r), r.start()),
                    _ => Default::default(),
                });
            add(body.start()..body.end(), left, each);
        }
        b"tuple_pattern" | b"declaration_expression" => {
            for id in super::super::csharp_patterns::declares(n) {
                add(block.clone(), id, None);
            }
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
                let value = value.map(transparent);
                callbacks.targets.insert(declared.start());
                if let Some(v) = value {
                    callbacks.initializers.insert(declared.start());
                    callbacks.bind(declared, v, source);
                    if let Some(ready @ TaskOrigin::Candidate(..)) = task_origin(v, source) {
                        callbacks
                            .initial_tasks
                            .insert(out.csharp.typed.len(), ready);
                    }
                }
                let (made, held) = value.map_or((None, None), |v| csharp_made(v, source));
                // The static type of `var` is that of its first value.
                out.csharp.typed.push(Typed {
                    span: block.clone(),
                    name: name(declared),
                    local,
                    ty: if implicit {
                        made.clone().or_else(|| {
                            let cast = value.filter(|v| v.ty() == b"cast_expression")?;
                            csharp_held(cast.field(b"type")?, source).0
                        })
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

// A later direct assignment can replace the value, but it cannot revoke
// a writer that has escaped. Keep both facts across every call boundary.
#[derive(Clone, Copy, Default, PartialEq)]
struct ReceiverState<'a> {
    value: Option<Option<&'a str>>,
    escaped: Option<Option<&'a str>>,
}

#[derive(Clone, Copy)]
struct Effect<'a> {
    after: usize,
    made: Option<&'a str>,
    direct: bool,
    escapes: bool,
}

impl<'a> ReceiverState<'a> {
    fn apply(&mut self, effect: Effect<'a>) {
        if effect.escapes {
            self.escaped = Some(merge_write(self.escaped, effect.made, false));
        }
        self.value = Some(merge_write(self.value, effect.made, effect.direct));
        if let Some(later) = self.escaped {
            self.value = Some(merge_write(self.value, later, false));
        }
    }

    fn join(&mut self, other: Self) {
        if let Some(value) = other.value {
            self.value = Some(merge_write(self.value, value, false));
        }
        if let Some(escaped) = other.escaped {
            self.escaped = Some(merge_write(self.escaped, escaped, false));
        }
    }
}

// Bind writes by lexical declaration before splitting the visible range.
fn csharp_locals<'a>(out: &'a Scopes, framework: &dyn Fn(&str, bool, usize) -> bool) -> LocalTypes {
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
    // A nested function owns its own suspension points. Its enclosing
    // function may still run entirely synchronously.
    let iterators: HashSet<_> = callbacks
        .yields
        .iter()
        .filter_map(|&at| bodies.around(at).next())
        .collect();
    let mut resumes: HashMap<usize, Vec<usize>> = HashMap::new();
    // A captured local proves readiness only if its initializer is known
    // and no assignment, deconstruction or by-reference write can replace it.
    let ready_task = |path: &str, global, pos| {
        let root = path.split_once('.').map_or(path, |(root, _)| root);
        (global || around(root, pos).is_none()) && framework(path, global, pos)
    };
    let mut ready_locals: HashSet<_> = callbacks
        .initial_tasks
        .iter()
        .filter_map(|(&i, origin)| {
            let TaskOrigin::Candidate(path, global, at) = origin else {
                return None;
            };
            (ready_task(path, *global, *at) && out.csharp.typed[i].local).then_some(i)
        })
        .collect();
    if !ready_locals.is_empty() {
        for w in &out.csharp.writes {
            if let Some(i) = read(&w.name, w.at) {
                ready_locals.remove(&i);
            }
        }
    }
    for &(at, after, ref origin) in &callbacks.suspensions {
        let ready = match origin {
            Some(TaskOrigin::Candidate(path, global, pos)) => ready_task(path, *global, *pos),
            Some(TaskOrigin::Local(name, pos)) => {
                read(name, *pos).is_some_and(|i| ready_locals.contains(&i))
            }
            None => false,
        };
        if ready {
            continue;
        }
        if let Some(j) = bodies.around(at).next() {
            resumes.entry(j).or_default().push(after);
        }
    }
    for points in resumes.values_mut() {
        points.sort_unstable();
    }
    let delayed = |j: usize, after| resumes.get(&j).is_some_and(|points| points[0] <= after);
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
    let repeated = Spans::new(out.csharp.repeated.iter().cloned());
    let mut replacements: HashMap<usize, Vec<_>> = HashMap::new();
    for (name, at, after) in &callbacks.assignments {
        if let (Some(i), Some(block)) = (read(name, *at), out.csharp.direct.get(at)) {
            replacements
                .entry(i)
                .or_default()
                .push((*at, *after, block));
        }
    }
    // A statement replaces a reaching definition only if control cannot
    // leave its block before the statement and still reach the use. A
    // continue reaches the back edge, a break reaches the loop exit, and
    // a return reaches the caller. Nested jumps stop at their own target.
    let bypass = |from: usize, at: usize, to: usize| {
        callbacks.jumps.iter().any(|&(pos, jump)| {
            if pos < from || pos >= at {
                return false;
            }
            let owner = bodies.around(pos).next();
            if owner != bodies.around(at).next() {
                return false;
            }
            match jump {
                Jump::Return => owner.is_some_and(|j| to >= callbacks.bodies[j].end),
                Jump::Goto => true,
                Jump::Break | Jump::Continue => {
                    let loop_end = repeated
                        .around(pos)
                        .next()
                        .map(|r| out.csharp.repeated[r].end);
                    if matches!(jump, Jump::Continue) {
                        loop_end.is_some_and(|end| at < end && end <= to)
                    } else {
                        let switch_end = callbacks
                            .switches
                            .iter()
                            .filter(|r| r.contains(&pos))
                            .map(|r| r.end);
                        loop_end
                            .into_iter()
                            .chain(switch_end)
                            .min()
                            .is_some_and(|end| at < end && end < to)
                    }
                }
            }
        })
    };
    // A copy can reach a use either directly or around a loop back edge.
    // A replacement must be on that path: one in a conditional sibling
    // block is only an alternative. A new local starts empty on each pass.
    let reaches = |i: usize, target: usize, pos: usize, sites: Option<&[Vec<Execution>]>| {
        let owner = bodies.around(target).next();
        let killed = |from, to, point| {
            replacements
                .get(&i)
                .into_iter()
                .flatten()
                .any(|&(at, after, block)| {
                    at != target
                        && from <= at
                        && after <= to
                        && block.contains(&point)
                        && !bypass(from, at, to)
                        && bodies.around(at).next() == bodies.around(point).next()
                })
        };
        let same_frame = |pos| {
            if target < pos && !killed(target, pos, target) && !killed(target, pos, pos) {
                return true;
            }
            repeated.around(pos).any(|j| {
                let r = &out.csharp.repeated[j];
                out.csharp.typed[i].span.start < r.start
                    && r.contains(&target)
                    && !killed(target, r.end, target)
                    && !killed(r.start, pos, pos)
            })
        };
        if bodies.around(pos).next() == owner {
            if same_frame(pos) {
                return true;
            }
            // An outer delegate may also survive a return and re-entry.
            let Some(j) = owner else { return false };
            let body = &callbacks.bodies[j];
            if out.csharp.typed[i].span.start >= body.start
                || killed(target, body.end, target)
                || killed(body.start, pos, pos)
            {
                return false;
            }
            return sites.is_none_or(|uses| {
                uses[j].len() > 1
                    || uses[j].iter().any(|site| {
                        site.escapes
                            || repeated.around(site.at).next().is_some()
                            || bodies.around(site.at).next().is_some()
                    })
            });
        }
        // Check a captured delegate at the calls that can enter its
        // reader, including replacements before or inside that reader.
        let Some(uses) = sites else { return true };
        let mut pending = vec![pos];
        let mut seen = HashSet::new();
        while let Some(at) = pending.pop() {
            let frame = bodies.around(at).next();
            if frame == owner {
                if same_frame(at) {
                    return true;
                }
                continue;
            }
            let Some(j) = frame else {
                // The reader is outside the writer's frame. Trace the
                // definition out through returns, requiring a reachable
                // invocation and a live binding on each exit.
                let mut exits = vec![target];
                let mut visited = HashSet::new();
                while let Some(source) = exits.pop() {
                    let Some(writer) = bodies.around(source).next() else {
                        if source == at
                            || (source < at && !killed(source, at, at))
                            || repeated
                                .around(at)
                                .any(|r| out.csharp.repeated[r].contains(&source))
                        {
                            return true;
                        }
                        continue;
                    };
                    let body = &callbacks.bodies[writer];
                    if killed(source, body.end, source) || !visited.insert(writer) {
                        continue;
                    }
                    for site in &uses[writer] {
                        if site.escapes {
                            return true;
                        }
                        exits.push(if site.at == body.start {
                            site.after.saturating_sub(1)
                        } else {
                            site.at
                        });
                    }
                }
                continue;
            };
            if killed(callbacks.bodies[j].start, at, at) || !seen.insert(j) {
                continue;
            }
            for site in &uses[j] {
                if site.escapes {
                    return true;
                }
                pending.push(site.at);
            }
        }
        false
    };
    // Prove each link in a delegate copy chain. An unknown replacement,
    // including null, can prevent a call even when only one lambda is known.
    let mut assigned: HashMap<usize, HashSet<usize>> = HashMap::new();
    for (name, at, _) in &callbacks.assignments {
        if let Some(i) = read(name, *at) {
            assigned.entry(i).or_default().insert(*at);
        }
    }
    for w in &out.csharp.writes {
        if let Some(i) = read(&w.name, w.at) {
            assigned.entry(i).or_default().insert(w.at);
        }
    }
    let definite_binding = |i: usize, target: usize, pos: usize| {
        let initial = callbacks.initializers.contains(&target);
        let fixed = assigned.get(&i).is_none();
        if initial && fixed {
            return true;
        }
        if target >= pos || bodies.around(target).next() != bodies.around(pos).next() {
            return false;
        }
        if !initial
            && !out
                .csharp
                .direct
                .get(&target)
                .is_some_and(|block| block.contains(&pos) && !bypass(block.start, target, pos))
        {
            return false;
        }
        !assigned.get(&i).into_iter().flatten().any(|&other| {
            other != target
                && (bodies.around(other).next() != bodies.around(pos).next()
                    || (target < other && other < pos)
                    || repeated.around(other).any(|j| {
                        let r = &out.csharp.repeated[j];
                        r.contains(&pos)
                            && !r.contains(&target)
                            && out.csharp.typed[i].span.start < r.start
                    }))
        })
    };
    // Only a local copy can postpone an effect
    // until a later, known call. A field, event, initializer or return can
    // expose the delegate to callers we cannot see.
    let collect_uses = |sites: Option<&[Vec<Execution>]>| -> Vec<Vec<Execution>> {
        callbacks
            .bodies
            .iter()
            .enumerate()
            .map(|(j, body)| {
                let mut pending = vec![(body.start, true)];
                let mut seen = HashSet::new();
                let mut found = Vec::new();
                while let Some((at, definite)) = pending.pop() {
                    if !seen.insert((at, definite)) {
                        continue;
                    }
                    if let Some(&site) = callbacks.calls.get(&at) {
                        // A discarded iterator result cannot be enumerated.
                        // A retained result may execute the body later.
                        let lazy = iterators.contains(&j);
                        if lazy && !site.escapes && callbacks.discarded.contains(&site.after) {
                            continue;
                        }
                        found.push(Execution {
                            definite: definite && site.definite && !lazy,
                            escapes: site.escapes || lazy,
                            ..site
                        });
                        continue;
                    }
                    if let Some((name, target)) = callbacks.bindings.get(&at) {
                        let scope = around(name, *target);
                        let local = read(name, *target).filter(|&i| {
                            let t = &out.csharp.typed[i];
                            t.local && !types.contains(&(t.span.start, t.span.end))
                        });
                        if local.is_some() || callbacks.functions.contains(&at) {
                            for &pos in callbacks.references.get(name).into_iter().flatten() {
                                if callbacks.targets.contains(&pos) || around(name, pos) != scope {
                                    continue;
                                }
                                if local.is_some_and(|i| !reaches(i, *target, pos, sites)) {
                                    continue;
                                }
                                pending.push((
                                    pos,
                                    definite
                                        && local.is_none_or(|i| definite_binding(i, *target, pos)),
                                ));
                            }
                            continue;
                        }
                    }
                    // Use the end of an anonymous body so its own write is not
                    // mistaken for an invocation inside that same callback.
                    found.push(Execution {
                        definite: false,
                        at,
                        after: if at == body.start { body.end } else { at },
                        escapes: true,
                    });
                }
                found
            })
            .collect()
    };
    // Resolve possible callers before pruning deferred references. The
    // first pass is a conservative upper bound, even for cycles.
    let candidates = collect_uses(None);
    let mut uses = collect_uses(Some(&candidates));
    // Multiple possible callees never independently overwrite each other.
    let mut unique = HashMap::new();
    for site in uses.iter().flatten() {
        *unique.entry(site.at).or_insert(0usize) += 1;
    }
    for site in uses.iter_mut().flatten() {
        site.definite &= unique[&site.at] == 1;
    }
    // The invocation belongs to the body containing the call, not to
    // the inline lambda being passed or stored there.
    let parent_of = |i: usize, j: usize, site: Execution| {
        bodies.around(site.after.saturating_sub(1)).find(|&p| {
            (p != j || site.at != callbacks.bodies[j].start)
                && out.csharp.typed[i].span.start < callbacks.bodies[p].start
        })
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
    // Index effects in their execution frame. None is the declaring
    // scope. A write reaches callers only through an invocation or escape.
    let mut effects: HashMap<(usize, Option<usize>), Vec<Effect>> = HashMap::new();
    for w in &out.csharp.writes {
        let Some(i) = read(&w.name, w.at) else {
            continue;
        };
        let local = &out.csharp.typed[i];
        let mut record = |frame: Option<usize>, at, end, escapes, own| {
            let start = frame.map_or(local.span.start, |j| callbacks.bodies[j].start);
            let block = match frame {
                Some(_) => callbacks.blocks.get(&start).copied(),
                None => Some(start),
            };
            // Merge loop-carried values at the outermost header that
            // does not recreate this local or re-enter this callback.
            let after = repeated
                .around(at)
                .map(|j| &out.csharp.repeated[j])
                .filter(|r| start < r.start && r.end <= local.span.end)
                .last()
                .map_or(end, |r| r.start);
            let direct = own
                && after == end
                && out
                    .csharp
                    .direct
                    .get(&w.at)
                    .is_some_and(|b| Some(b.start) == block);
            effects.entry((i, frame)).or_default().push(Effect {
                after,
                made: w.made.as_deref(),
                direct,
                escapes,
            });
        };
        let frame = captured_by(i, w.at);
        record(frame, w.at, w.after, false, true);
        // Waiting for this callback covers its own continuation only.
        // A detached writer that it started can still run after it returns.
        let mut pending: Vec<_> = frame
            .into_iter()
            .map(|j| (j, false, delayed(j, w.after)))
            .collect();
        let mut seen = HashSet::new();
        while let Some((j, escaped, deferred)) = pending.pop() {
            if !seen.insert((j, escaped, deferred)) {
                continue;
            }
            for &site in &uses[j] {
                let parent = parent_of(i, j, site);
                let wait = callbacks.awaited.get(&site.after);
                // An unknown await may already be ready. Join the write at
                // this call as well as retaining it across subsequent resets.
                let escapes = escaped || site.escapes || (deferred && wait.is_none());
                let after = if deferred {
                    wait.copied().unwrap_or(site.after)
                } else {
                    site.after
                };
                record(parent, site.after.saturating_sub(1), after, escapes, false);
                if let Some(p) = parent {
                    pending.push((p, escapes, delayed(p, after)));
                }
            }
        }
    }
    // The effects above are possible writes, even for cycles. For a
    // unique, unconditional call also apply the callee's final definite
    // value, after its possible writes. Process callees before callers so
    // the order comes from the calls, independent of declaration order.
    let mut callers: HashMap<_, Vec<_>> = HashMap::new();
    let mut remaining = HashMap::new();
    for &(i, frame) in effects.keys() {
        let Some(j) = frame else { continue };
        remaining.entry((i, j)).or_insert(0usize);
        for &site in uses[j].iter().filter(|s| s.definite) {
            let parent = parent_of(i, j, site);
            let block = match parent {
                Some(p) => callbacks.blocks.get(&callbacks.bodies[p].start).copied(),
                None => Some(out.csharp.typed[i].span.start),
            };
            if !block.is_some_and(|b| {
                callbacks.standalone.get(&site.after) == Some(&b) && !bypass(b, site.at, site.after)
            }) {
                continue;
            }
            callers
                .entry((i, j))
                .or_default()
                .push((parent, site.after));
            if let Some(p) = parent {
                *remaining.entry((i, p)).or_default() += 1;
            }
        }
    }
    let mut ready: Vec<_> = remaining
        .iter()
        .filter_map(|(&key, &n)| (n == 0).then_some(key))
        .collect();
    while let Some((i, j)) = ready.pop() {
        let body = &callbacks.bodies[j];
        // Summarize both the synchronous prefix and normal completion.
        // An unawaited call can promise only the former.
        let mut prefix = None;
        let mut result = ReceiverState::default();
        let mut replaced = false;
        if let Some(events) = effects.get_mut(&(i, Some(j))) {
            events.sort_by_key(|e| (e.after, e.direct));
            for mut e in events.iter().copied() {
                e.direct &= !bypass(body.start, e.after, body.end);
                replaced |= e.direct;
                result.apply(e);
                if replaced && !delayed(j, e.after) {
                    prefix = result.value;
                }
            }
        }
        for &(parent, after) in callers.get(&(i, j)).into_iter().flatten() {
            // A configured await evaluates its arguments after invocation
            // but before observing completion. Keep those two boundaries.
            let end = callbacks.awaited.get(&after).copied().filter(|_| replaced);
            let mut replace = |at, made| {
                effects.entry((i, parent)).or_default().push(Effect {
                    after: at,
                    made,
                    direct: true,
                    escapes: false,
                });
            };
            if let Some(made) = prefix.filter(|_| end != Some(after)) {
                replace(after, made);
            }
            if let (Some(end), Some(made)) = (end, result.value) {
                replace(end, made);
            }
            if let Some(p) = parent {
                if let Some(count) = remaining.get_mut(&(i, p)) {
                    *count -= 1;
                    if *count == 0 {
                        ready.push((i, p));
                    }
                }
            }
        }
    }
    // While a callback is suspended the caller can change a captured
    // value. Join those writes at resumption, keeping earlier reads and
    // direct assignments after the await in their original order.
    let mut resumed = Vec::new();
    for (&i, readers) in &captures {
        if resumes.is_empty() {
            break;
        }
        let mut pending: Vec<_> = readers.iter().copied().collect();
        let mut seen = HashSet::new();
        while let Some(j) = pending.pop() {
            if !seen.insert(j) {
                continue;
            }
            pending.extend(uses[j].iter().filter_map(|&site| parent_of(i, j, site)));
            let Some(points) = resumes.get(&j) else {
                continue;
            };
            let mut ancestors = vec![j];
            let mut visited = HashSet::new();
            let mut later = ReceiverState::default();
            while let Some(child) = ancestors.pop() {
                if !visited.insert(child) {
                    continue;
                }
                for &site in &uses[child] {
                    let parent = parent_of(i, child, site);
                    ancestors.extend(parent);
                    if callbacks.awaited.contains_key(&site.after) {
                        continue;
                    }
                    for &effect in effects.get(&(i, parent)).into_iter().flatten() {
                        if effect.after > site.after {
                            later.apply(Effect {
                                direct: false,
                                ..effect
                            });
                        }
                    }
                }
            }
            for (value, escapes) in [(later.value, false), (later.escaped, true)] {
                if let Some(made) = value {
                    for &after in points {
                        resumed.push((
                            (i, Some(j)),
                            Effect {
                                after,
                                made,
                                direct: false,
                                escapes,
                            },
                        ));
                    }
                }
            }
        }
    }
    for (key, effect) in resumed {
        effects.entry(key).or_default().push(effect);
    }
    for changes in effects.values_mut() {
        changes.sort_by_key(|e| (e.after, e.direct));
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
        let initial = ReceiverState {
            value: t
                .made
                .as_deref()
                .map(Some)
                .or(t.unknown_initial.then_some(None)),
            escaped: None,
        };
        let changes = |frame| effects.get(&(i, frame)).map_or(&[][..], Vec::as_slice);
        let mut emit_frame = |mut range: Range<usize>,
                              frame,
                              mut state: ReceiverState<'a>,
                              mut chain: Option<Chain>| {
            for &effect in changes(frame) {
                let before = state.value;
                state.apply(effect);
                if before != state.value || chain.is_some() {
                    emit(
                        range.start..effect.after.min(range.end),
                        before.flatten(),
                        chain.take(),
                    );
                    range.start = effect.after;
                }
            }
            emit(range, state.value.flatten(), chain);
        };
        emit_frame(span, None, initial, t.chain.clone());
        let Some(readers) = captures.get(&i) else {
            continue;
        };

        // Trace backwards to include callers that do not themselves
        // mention this local. Then feed entries forward only from the
        // declaring scope. Cycles terminate as differing values join to
        // unknown and escaped writers can only accumulate.
        let mut calls: HashMap<_, Vec<_>> = HashMap::new();
        let mut pending: Vec<_> = readers.iter().map(|&j| (j, None)).collect();
        let mut seen = HashSet::new();
        while let Some((j, escaped)) = pending.pop() {
            if !seen.insert((j, escaped)) {
                continue;
            }
            for &site in &uses[j] {
                let parent = parent_of(i, j, site);
                let target = escaped.unwrap_or(j);
                let later = escaped.is_some() || site.escapes;
                calls.entry(parent).or_default().push((
                    target,
                    Execution {
                        escapes: later,
                        ..site
                    },
                ));
                if let Some(p) = parent {
                    pending.push((p, None));
                    // An escaped reader can still run after its caller
                    // returns. Include the continuation of every caller.
                    if later {
                        pending.push((p, Some(target)));
                    }
                }
            }
        }
        let mut entries = HashMap::from([(None, initial)]);
        let mut queue = vec![None];
        while let Some(frame) = queue.pop() {
            for &(j, site) in calls.get(&frame).into_iter().flatten() {
                let mut entry = entries[&frame];
                let events = changes(frame);
                // Argument evaluation precedes entry. The invocation's
                // own effects take place after it.
                let split = events.partition_point(|e| e.after < site.after);
                for &event in &events[..split] {
                    entry.apply(event);
                }
                if site.escapes {
                    let mut later = entry;
                    for &event in &events[split..] {
                        later.apply(event);
                        entry.join(later);
                    }
                }
                let previous = entries.get(&Some(j)).copied();
                let next = entries.entry(Some(j)).or_default();
                next.join(entry);
                if previous != Some(*next) {
                    queue.push(Some(j));
                }
            }
        }
        for &j in readers {
            let entry = entries.get(&Some(j)).copied().unwrap_or_else(|| {
                // No reachable invocation. Retain a stable construction
                // when no execution can have changed the local.
                if changes(None).is_empty() {
                    initial
                } else {
                    ReceiverState {
                        value: Some(None),
                        escaped: None,
                    }
                }
            });
            emit_frame(callbacks.bodies[j].clone(), Some(j), entry, t.chain.clone());
        }
    }
    locals.sort_by_key(|l| (l.span.start, std::cmp::Reverse(l.span.end)));
    let spans = Spans::new(locals.iter().map(|l| l.span.clone()));
    LocalTypes(locals, spans)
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
