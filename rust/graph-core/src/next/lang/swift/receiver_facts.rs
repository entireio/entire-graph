//! Swift receivers that need the structure of a declaration or a lexical scope.
//! Keep byte positions, never native nodes, after the file's tree is dropped.
use super::*;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

#[derive(Default)]
pub(crate) struct Facts {
    pub fields_only: bool,
    pub fields: HashMap<usize, (Value, bool)>,
    pub globals: HashMap<String, Value>,
    pub results: HashMap<usize, ResultType>,
    pub parameters: HashMap<usize, Parameters>,
    pub calls: BTreeMap<usize, Call>,
    closure_calls: BTreeMap<usize, usize>,
    type_boundaries: BTreeMap<usize, Option<usize>>,
    bindings: HashMap<String, Vec<(Range<usize>, Value)>>,
}

pub(crate) enum ResultType {
    Single(String),
    Tuple(Vec<String>),
}

pub(crate) enum Value {
    Typed(String),
    Parameter(String),
    CasePayload(String),
    Closure,
    Property(String),
    Factory(String, Option<usize>),
    MethodResult(String, String),
    Choice(Box<[Value; 2]>),
    Alias(String, usize),
    Element(String, usize),
    Unknown,
}

pub(crate) struct Parameters {
    labels: Vec<String>,
    flexible: bool,
}

impl Parameters {
    pub fn can_match(&self, args: &[Option<String>]) -> bool {
        if self.flexible {
            // Defaults and variadics can change positions, but cannot introduce new labels.
            return args
                .iter()
                .flatten()
                .all(|label| label == "_" || self.labels.contains(label));
        }
        self.labels.len() == args.len()
            && self
                .labels
                .iter()
                .zip(args)
                .all(|(param, arg)| arg.as_ref().is_none_or(|label| label == param))
    }
}

pub(crate) struct Call {
    pub function_start: Option<usize>,
    pub receiver: Range<usize>,
    pub method_end: usize,
    pub argument_labels: Vec<Option<String>>,
}

impl Facts {
    // A local closure invocation is not a bare call to a same-named method.
    // Blank only its name, leaving arguments and all byte offsets intact.
    pub fn mask_closure_calls(&self, block: &str, offset: usize) -> Option<String> {
        let mut masked = None;
        for (&start, &end) in self.closure_calls.range(offset..offset + block.len()) {
            if end <= offset + block.len() {
                let bytes = masked.get_or_insert_with(|| block.as_bytes().to_vec());
                bytes[start - offset..end - offset].fill(b' ');
            }
        }
        String::from_utf8(masked?).ok()
    }

    pub fn type_start(&self, at: usize) -> Option<usize> {
        self.type_boundaries
            .range(..=at)
            .next_back()
            .and_then(|(_, start)| *start)
    }

    pub fn binding(&self, name: &str, at: usize) -> Option<&Value> {
        let entries = self.bindings.get(name)?;
        let start = self.type_start(at).unwrap_or(0);
        entries
            .iter()
            .rev()
            .find(|(span, _)| span.start >= start && span.contains(&at))
            .map(|(_, value)| value)
    }

    fn bind(&mut self, name: &str, span: Range<usize>, value: Value) {
        if name != "_" && !span.is_empty() {
            self.bindings
                .entry(name.into())
                .or_default()
                .push((span, value));
        }
    }
}

fn child(n: Node, kind: &[u8]) -> Option<Node> {
    n.children().into_iter().find(|c| c.ty() == kind)
}

fn type_name(mut n: Node, src: &[u8]) -> String {
    // Swift spells an optional existential as (any Runner)?. Only a
    // single parenthesized type is transparent, never a tuple or composition.
    loop {
        let inner = match n.ty() {
            b"optional_type" => n.field(b"wrapped"),
            b"tuple_type" => match n.children().as_slice() {
                [item] => item.field(b"element"),
                _ => None,
            },
            b"existential_type" | b"opaque_type" => child(n, b"user_type"),
            _ => None,
        };
        let Some(inner) = inner else { break };
        n = inner;
    }
    let text = n.text_str(src).trim_end_matches(['?', '!']);
    if !text.contains('<') {
        return text.to_owned();
    }
    // Remove whole argument lists, retaining qualification and array brackets.
    let mut name = String::new();
    let mut start = n.start();
    let mut pending = vec![n];
    while let Some(node) = pending.pop() {
        if node.ty() == b"type_arguments" {
            name.push_str(&text[start - n.start()..node.start() - n.start()]);
            start = node.end();
        } else {
            pending.extend(node.children().into_iter().rev());
        }
    }
    name.push_str(&text[start - n.start()..]);
    name
}

fn unwrapped(mut value: Node, src: &[u8]) -> Node {
    loop {
        let inner = match value.ty() {
            b"await_expression" | b"try_expression" => value.field(b"expr"),
            b"postfix_expression"
                if value
                    .field(b"operation")
                    .is_some_and(|op| op.ty() == b"bang") =>
            {
                value.field(b"target")
            }
            b"tuple_expression" if value.children().len() == 1 => value.field(b"value"),
            b"call_expression"
                if value
                    .children()
                    .first()
                    .is_some_and(|c| c.text(src) == b"Optional") =>
            {
                child(value, b"call_suffix")
                    .and_then(|s| child(s, b"value_arguments"))
                    .and_then(|args| match args.children().as_slice() {
                        [arg] if arg.field(b"name").is_none() => arg.field(b"value"),
                        _ => None,
                    })
            }
            b"navigation_expression" if value.text(src).ends_with(b".self") => {
                value.field(b"target")
            }
            _ => None,
        };
        let Some(inner) = inner else { break };
        value = inner;
    }
    value
}

fn initializer_value(value: Node, src: &[u8]) -> Value {
    let value = unwrapped(value, src);
    let branches = match value.ty() {
        b"nil_coalescing_expression" => value.field(b"value").zip(value.field(b"if_nil")),
        b"ternary_expression" => value.field(b"if_true").zip(value.field(b"if_false")),
        _ => None,
    };
    if let Some((left, right)) = branches {
        return Value::Choice(Box::new(
            [left, right].map(|n| simple_value(unwrapped(n, src), src)),
        ));
    }
    simple_value(value, src)
}

fn constructor_type(value: Node, src: &[u8]) -> Option<String> {
    if let Some(ty) = value.field(b"constructed_type") {
        return Some(type_name(ty, src));
    }
    // The grammar can read Store<Int>.init() as Store < (Int > .init()).
    // Require adjacent angle brackets and an actual initializer invocation.
    if value.ty() == b"comparison_expression" {
        let owner = value.field(b"lhs")?;
        let mut tail = value.field(b"rhs")?;
        while matches!(tail.ty(), b"comparison_expression" | b"bitwise_operation") {
            tail = tail.field(b"rhs")?;
        }
        let args = &src[owner.end()..tail.start()];
        if !args.starts_with(b"<")
            || !args.ends_with(b">")
            || tail.ty() != b"call_expression"
            || tail.children().first()?.text(src) != b".init"
        {
            return None;
        }
        let name = owner.text_str(src);
        return name
            .split('.')
            .all(crate::unicode::capitalised)
            .then(|| name.into());
    }
    if value.ty() != b"call_expression" {
        return None;
    }
    let callee = *value.children().first()?;
    if let Some(ty) = callee.field(b"target").filter(|t| t.ty() == b"user_type") {
        if callee.field(b"suffix")?.text(src) == b".init" {
            return Some(type_name(ty, src));
        }
    }
    if !matches!(callee.ty(), b"simple_identifier" | b"navigation_expression") {
        return None;
    }
    let name = callee.text_str(src);
    let name = name.strip_suffix(".init").unwrap_or(name);
    name.split('.')
        .all(crate::unicode::capitalised)
        .then(|| name.into())
}

fn simple_value(value: Node, src: &[u8]) -> Value {
    if value.ty() == b"as_expression" {
        // The cast supplies the result type, even for as? and as!.
        return value
            .field(b"name")
            .map_or(Value::Unknown, |ty| Value::Typed(type_name(ty, src)));
    }
    if let Some(ty) = constructor_type(value, src) {
        return Value::Typed(ty);
    }
    if value.ty() == b"call_expression" {
        if let Some(callee) = value.children().first() {
            if callee.ty() == b"simple_identifier" {
                return Value::Factory(callee.text_str(src).into(), None);
            }
            if let (Some(owner), Some(method)) = (
                callee
                    .field(b"target")
                    .and_then(|n| constructor_type(n, src)),
                callee.field(b"suffix").and_then(|s| s.field(b"suffix")),
            ) {
                return Value::MethodResult(owner, method.text_str(src).into());
            }
        }
    }
    match value.ty() {
        b"simple_identifier" => Value::Alias(value.text_str(src).into(), value.start()),
        b"navigation_expression" => value
            .text_str(src)
            .strip_prefix("self.")
            .map_or(Value::Unknown, |field| Value::Property(field.into())),
        _ => Value::Unknown,
    }
}

pub(super) struct PropertyBinding<'a> {
    pub pattern: Node,
    pub end: usize,
    tokens: &'a [Node],
}

// Only direct commas separate bindings. Commas inside tuples and calls
// belong to their respective expression nodes.
pub(super) fn property_bindings(tokens: &[Node]) -> impl Iterator<Item = PropertyBinding<'_>> {
    tokens.split(|c| c.ty() == b",").filter_map(|part| {
        Some(PropertyBinding {
            pattern: *part.iter().find(|c| c.ty() == b"pattern")?,
            end: part.last()?.end(),
            tokens: part,
        })
    })
}

fn property(facts: &mut Facts, n: Node, parent: Node, src: &[u8]) {
    let member = matches!(
        parent.ty(),
        b"class_body" | b"enum_class_body" | b"protocol_body"
    );
    if facts.fields_only && (!member || n.has_error()) {
        return;
    }
    let tokens = n.all_children();
    let multiple = tokens.iter().any(|c| c.ty() == b",");
    let static_member = member
        && child(n, b"modifiers").is_some_and(|m| {
            m.text_str(src)
                .split_whitespace()
                .any(|w| matches!(w, "static" | "class"))
        });
    for PropertyBinding {
        pattern,
        end,
        tokens: part,
    } in property_bindings(&tokens)
    {
        let annotation = part
            .iter()
            .find(|c| c.ty() == b"type_annotation")
            .and_then(|a| a.field(b"name"));
        let rhs = part
            .iter()
            .skip_while(|c| c.ty() != b"=")
            .skip(1)
            .find(|c| !matches!(c.ty(), b"comment" | b"multiline_comment"))
            .copied();
        let value = match (annotation, rhs) {
            (_, Some(expr)) if expr.ty() == b"lambda_literal" => Value::Closure,
            (Some(ty), _) => Value::Typed(type_name(ty, src)),
            (_, Some(expr)) => initializer_value(expr, src),
            _ => Value::Unknown,
        };
        if member {
            let value = match value {
                Value::Typed(_) => value,
                Value::Unknown if static_member => {
                    let Some(nav) = rhs
                        .filter(|v| v.ty() == b"call_expression")
                        .and_then(|v| child(v, b"navigation_expression"))
                    else {
                        continue;
                    };
                    Value::Factory(nav.text_str(src).into(), None)
                }
                _ => continue,
            };
            let start = if multiple { pattern.start() } else { n.start() };
            facts.fields.insert(start, (value, static_member));
        } else {
            bind_property(facts, pattern, parent, end, value, src);
        }
    }
}

fn bind_property(
    facts: &mut Facts,
    pattern: Node,
    parent: Node,
    end: usize,
    value: Value,
    src: &[u8],
) {
    if parent.ty() == b"source_file" {
        if let Some(name) = pattern.field(b"bound_identifier") {
            facts.globals.insert(name.text_str(src).into(), value);
        }
    } else if parent.ty() == b"statements" {
        let span = end..parent.end();
        if let Some(name) = pattern.field(b"bound_identifier") {
            facts.bind(name.text_str(src), span, value);
        } else {
            for (i, item) in pattern
                .children()
                .into_iter()
                .filter(|p| p.ty() == b"pattern")
                .enumerate()
            {
                if let (Value::Factory(factory, _), Some(name)) =
                    (&value, child(item, b"simple_identifier"))
                {
                    facts.bind(
                        name.text_str(src),
                        span.clone(),
                        Value::Factory(factory.clone(), Some(i)),
                    );
                } else {
                    bind_pattern(facts, item, span.clone(), None, src);
                }
            }
        }
    }
}

// A pattern can bind names even when the initializer gives us no type.
// Walk nested tuples and enum payloads without treating the case name as a local.
fn bind_pattern(
    facts: &mut Facts,
    pattern: Node,
    span: Range<usize>,
    case: Option<Node>,
    src: &[u8],
) {
    let mut stack = vec![(pattern, case)];
    while let Some((p, case)) = stack.pop() {
        let children = p.children();
        if let (Some(ty), Some(name)) = (
            p.field(b"name").filter(|t| t.ty() == b"user_type"),
            child(p, b"pattern").and_then(|pat| pat.field(b"bound_identifier")),
        ) {
            facts.bind(
                name.text_str(src),
                span.clone(),
                Value::Typed(type_name(ty, src)),
            );
            continue;
        }
        if let Some(name) = p
            .field(b"bound_identifier")
            .or_else(|| match children.as_slice() {
                [name] if name.ty() == b"simple_identifier" => Some(*name),
                _ => None,
            })
        {
            let value = case.map_or(Value::Unknown, |c| {
                Value::CasePayload(c.text_str(src).into())
            });
            facts.bind(name.text_str(src), span.clone(), value);
        }
        let payload = child(p, b"simple_identifier");
        stack.extend(
            children
                .into_iter()
                .filter(|c| c.ty() == b"pattern")
                .map(|c| (c, payload)),
        );
    }
}

fn parameter_type(param: Node) -> Option<Node> {
    param.children().into_iter().find(|p| {
        matches!(
            p.ty(),
            b"user_type" | b"optional_type" | b"array_type" | b"existential_type" | b"opaque_type"
        )
    })
}

fn bind_parameter(facts: &mut Facts, param: Node, body: Node, src: &[u8]) {
    let Some(name) = param.field(b"name") else {
        return;
    };
    let value =
        parameter_type(param).map_or(Value::Unknown, |ty| Value::Parameter(type_name(ty, src)));
    facts.bind(name.text_str(src), body.start()..body.end(), value);
}

fn bind_captures(facts: &mut Facts, lambda: Node, src: &[u8]) {
    let Some(captures) = lambda.field(b"captures") else {
        return;
    };
    for item in captures.children() {
        // Shorthand captures keep their outer binding. Initializers also
        // see the outer scope, including the other names in this list.
        if let (Some(name), Some(rhs)) = (item.field(b"name"), item.field(b"value")) {
            facts.bind(
                name.text_str(src),
                captures.end()..lambda.end(),
                initializer_value(rhs, src),
            );
        }
    }
}

fn conditional(facts: &mut Facts, n: Node, parent: Node, src: &[u8]) {
    let tokens = n.all_children();
    let end = tokens
        .iter()
        .find(|t| t.ty() == b"else")
        .map_or(n.end(), |t| t.start());
    let conditions = tokens
        .split(|t| matches!(t.ty(), b"{" | b"else"))
        .next()
        .unwrap_or_default();
    for clause in conditions.split(|t| t.ty() == b",") {
        let Some(last) = clause.last() else { continue };
        // The initializer still sees the old binding. A guard also binds the
        // name after the statement, but never inside its else block.
        let after_guard = (n.ty() == b"guard_statement").then(|| n.end()..parent.end());
        let scopes = std::iter::once(last.end()..end).chain(after_guard);
        let mut previous = None;
        for (i, token) in clause.iter().enumerate() {
            if token.ty() == b"pattern" {
                for span in scopes.clone() {
                    bind_pattern(facts, *token, span, previous, src);
                }
            }
            if token.ty() == b"simple_identifier" {
                previous = Some(*token);
            }
            if token.ty() != b"value_binding_pattern" {
                continue;
            }
            let Some(name) = clause.get(i + 1).filter(|c| c.ty() == b"simple_identifier") else {
                continue;
            };
            for span in scopes.clone() {
                let value = match &clause[i + 2..] {
                    [] => Some(Value::Alias(name.text_str(src).into(), name.start())),
                    [ty, ..] if ty.ty() == b"type_annotation" => {
                        ty.field(b"name").map(|t| Value::Typed(type_name(t, src)))
                    }
                    [eq, rhs] if eq.ty() == b"=" => Some(initializer_value(*rhs, src)),
                    _ => None,
                };
                facts.bind(name.text_str(src), span, value.unwrap_or(Value::Unknown));
            }
        }
    }
}

fn collection_element(target: Node, src: &[u8]) -> Value {
    match target.ty() {
        b"simple_identifier" => Value::Element(target.text_str(src).into(), target.start()),
        // The grammar also reads [stored] as an array type.
        b"array_type" => target.field(b"name").map_or(Value::Unknown, |item| {
            Value::Alias(item.text_str(src).into(), item.start())
        }),
        b"array_literal" => match target.children().as_slice() {
            [item] => initializer_value(*item, src),
            _ => Value::Unknown,
        },
        _ => Value::Unknown,
    }
}

fn call(facts: &mut Facts, n: Node, function_start: Option<usize>, src: &[u8]) {
    let Some(nav) = n.children().first().copied() else {
        return;
    };
    if nav.ty() == b"simple_identifier"
        && matches!(
            facts.binding(nav.text_str(src), nav.start()),
            Some(Value::Closure)
        )
    {
        facts.closure_calls.insert(nav.start(), nav.end());
    }
    if nav.ty() != b"navigation_expression" {
        return;
    }
    let Some(target) = nav.field(b"target") else {
        return;
    };
    let target = unwrapped(target, src);
    let Some(method) = nav.field(b"suffix").and_then(|s| s.field(b"suffix")) else {
        return;
    };
    let Some(suffix) = child(n, b"call_suffix") else {
        return;
    };
    if method.text(src) == b"forEach" {
        if let Some(lambda) = child(suffix, b"lambda_literal") {
            let span = lambda.start()..lambda.end();
            let param = lambda
                .field(b"type")
                .and_then(|ty| child(ty, b"lambda_function_type_parameters"))
                .and_then(|params| child(params, b"lambda_parameter"));
            let name = param
                .and_then(|p| p.field(b"name"))
                .map_or("$0", |p| p.text_str(src));
            let value = if let Some(ty) = param.and_then(parameter_type) {
                Value::Typed(type_name(ty, src))
            } else {
                collection_element(target, src)
            };
            facts.bind(name, span, value);
        }
    }
    if matches!(target.ty(), b"simple_identifier" | b"navigation_expression") {
        let mut argument_labels = Vec::new();
        for part in suffix.children() {
            match part.ty() {
                b"value_arguments" => {
                    for arg in part
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"value_argument")
                    {
                        let label = arg.field(b"name").map_or("_", |label| label.text_str(src));
                        argument_labels.push(Some(label.to_owned()));
                    }
                }
                // The first trailing closure omits its label.
                b"lambda_literal" => argument_labels.push(None),
                _ => {}
            }
        }
        facts.calls.insert(
            method.start(),
            Call {
                function_start,
                receiver: target.start()..target.end(),
                method_end: method.end(),
                argument_labels,
            },
        );
    }
}

// Eligible declarations already have the receiver grammar and Swift mask.
// Keep only owned facts until the single hierarchy-building consumer.
pub(crate) fn project(file: &mut File, tree: &Tree, _: bool) {
    if let Ok(source) = std::str::from_utf8(&file.content) {
        let facts = Box::new(from_tree(tree, source));
        file.project(crate::next::Projection::Swift(std::sync::Mutex::new(Some(
            facts,
        ))));
    }
}

pub(crate) fn read(
    file: &File,
    budget: Option<&(u64, String)>,
) -> Result<Option<Facts>, Diagnostic> {
    let Ok(source) = std::str::from_utf8(&file.content) else {
        return Ok(None);
    };
    if crate::syntax::default_budget(budget) {
        if let Some(crate::next::Projection::Swift(slot)) = file.projection() {
            if let Some(facts) = slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                return Ok(Some(*facts));
            }
        }
    }
    let tree = receiver_tree(file, source, budget)?;
    Ok(Some(from_tree(&tree, source)))
}

fn from_tree(tree: &Tree, source: &str) -> Facts {
    let src = source.as_bytes();
    let root = unsafe { ts_tree_root_node(tree.0) };
    // A damaged tree cannot establish lexical scopes. An intact member
    // declaration can still supply the type of its matching field symbol.
    let mut facts = Facts {
        fields_only: root.has_error(),
        ..Facts::default()
    };
    let mut stack = vec![(root, root, None)];
    while let Some((n, parent, mut function_start)) = stack.pop() {
        let children = n.children();
        match n.ty() {
            b"property_declaration" | b"protocol_property_declaration" => {
                property(&mut facts, n, parent, src)
            }
            _ if facts.fields_only => {}
            b"class_declaration" | b"protocol_declaration" => {
                // Local types cannot capture enclosing variables. Restore the
                // outer scope after the type, including for nested local types.
                let outer = facts.type_start(n.start());
                facts.type_boundaries.insert(n.start(), Some(n.start()));
                facts.type_boundaries.insert(n.end(), outer);
            }
            b"enum_class_body" => {
                if let Some(owner) = parent.field(b"name") {
                    for entry in children.iter().filter(|c| c.ty() == b"enum_entry") {
                        facts
                            .fields
                            .insert(entry.start(), (Value::Typed(type_name(owner, src)), true));
                    }
                }
            }
            b"if_statement" | b"guard_statement" | b"while_statement" => {
                conditional(&mut facts, n, parent, src)
            }
            b"call_expression" => call(&mut facts, n, function_start, src),
            b"parameter" => {
                if let Some(body) = parent.field(b"body") {
                    bind_parameter(&mut facts, n, body, src);
                }
            }
            b"for_statement" | b"catch_block" | b"switch_entry" => {
                if let Some(body) = children
                    .iter()
                    .find(|c| matches!(c.ty(), b"where_clause" | b"statements"))
                {
                    let span = body.start()..n.end();
                    if n.ty() == b"catch_block" && n.field(b"error").is_none() {
                        facts.bind("error", span.clone(), Value::Unknown);
                    }
                    for pattern in children
                        .iter()
                        .filter(|p| matches!(p.ty(), b"pattern" | b"switch_pattern"))
                    {
                        if let (Some(name), Some(collection)) =
                            (pattern.field(b"bound_identifier"), n.field(b"collection"))
                        {
                            facts.bind(
                                name.text_str(src),
                                span.clone(),
                                collection_element(collection, src),
                            );
                        } else {
                            bind_pattern(&mut facts, *pattern, span.clone(), None, src);
                        }
                    }
                }
            }
            b"lambda_literal" => {
                bind_captures(&mut facts, n, src);
                // call() has already inferred the first parameter of a forEach.
                let inferred = |facts: &Facts, name: &str| {
                    facts
                        .bindings
                        .get(name)
                        .and_then(|entries| entries.last())
                        .is_some_and(|(span, _)| span.start == n.start())
                };
                if let Some(params) = n
                    .field(b"type")
                    .and_then(|ty| child(ty, b"lambda_function_type_parameters"))
                {
                    for param in params
                        .children()
                        .into_iter()
                        .filter(|p| p.ty() == b"lambda_parameter")
                    {
                        if !param
                            .field(b"name")
                            .is_some_and(|name| inferred(&facts, name.text_str(src)))
                        {
                            bind_parameter(&mut facts, param, n, src);
                        }
                    }
                } else if !inferred(&facts, "$0") {
                    facts.bind("$0", n.start()..n.end(), Value::Unknown);
                }
            }
            b"function_declaration" => {
                function_start = Some(n.start());
                let params = children.iter().filter(|c| c.ty() == b"parameter");
                let flexible = n.field(b"default_value").is_some()
                    || params.clone().any(|p| p.text_str(src).contains("..."));
                let labels = params
                    .map(|p| {
                        p.field(b"external_name")
                            .or_else(|| p.field(b"name"))
                            .map_or("_", |name| name.text_str(src))
                            .to_owned()
                    })
                    .collect();
                facts
                    .parameters
                    .insert(n.start(), Parameters { labels, flexible });
                let tokens = n.all_children();
                if let Some(ty) = tokens
                    .windows(2)
                    .find(|pair| pair[0].ty() == b"->")
                    .map(|pair| pair[1])
                {
                    let result = if ty.ty() == b"tuple_type" {
                        ResultType::Tuple(
                            ty.children()
                                .into_iter()
                                .filter(|c| c.ty() == b"tuple_type_item")
                                .map(|item| {
                                    item.children()
                                        .last()
                                        .map_or(String::new(), |t| type_name(*t, src))
                                })
                                .collect(),
                        )
                    } else {
                        ResultType::Single(type_name(ty, src))
                    };
                    facts.results.insert(n.start(), result);
                }
            }
            _ => {}
        }
        stack.extend(children.into_iter().rev().map(|c| (c, n, function_start)));
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_projection_is_consumed_once_and_falls_back() {
        let mut file = File {
            language: "Swift".into(),
            ..File::default()
        };
        file.content
            .extend_from_slice(b"struct A { func run(view: View) { view.show() } }");
        let source = std::str::from_utf8(&file.content).unwrap();
        let tree = receiver_tree(&file, source, None).unwrap();
        project(&mut file, &tree, false);
        let Some(crate::next::Projection::Swift(slot)) = file.projection() else {
            panic!("missing projection")
        };
        let custom = read(&file, Some(&(10_000_000, "10s".into())))
            .unwrap()
            .unwrap();
        assert!(slot.lock().unwrap().is_some());
        let first = read(&file, Some(&(5_000_000, "5s".into())))
            .unwrap()
            .unwrap();
        assert!(!first.calls.is_empty());
        assert!(first.calls.keys().eq(custom.calls.keys()));
        assert!(slot.lock().unwrap().is_none());
        let second = read(&file, None).unwrap().unwrap();
        assert!(first.calls.keys().eq(second.calls.keys()));
    }

    #[test]
    fn damaged_tree_keeps_only_intact_fields() {
        let mut file = File {
            language: "Swift".into(),
            ..File::default()
        };
        file.content.extend_from_slice(
            b"struct Caller { let field = Store(); func f() { let x = Store(); x.save() } }\nfunc broken(",
        );
        let facts = read(&file, None).expect("receiver parse").expect("UTF-8");
        assert!(facts.fields_only);
        assert_eq!(facts.fields.len(), 1);
        assert!(facts.calls.is_empty() && facts.bindings.is_empty() && facts.parameters.is_empty());
        file.content.push(0xff);
        assert!(read(&file, None).expect("receiver parse").is_none());
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn damaged_tree_keeps_only_intact_fields() {
        let mut file = File {
            language: "Swift".into(),
            ..File::default()
        };
        file.content.extend_from_slice(
            b"struct Caller { let field = Store(); func f() { let x = Store(); x.save() } }\nfunc broken(",
        );
        let facts = read(&file, None).expect("receiver parse").expect("UTF-8");
        assert!(facts.fields_only);
        assert_eq!(facts.fields.len(), 1);
        assert!(facts.calls.is_empty() && facts.bindings.is_empty() && facts.parameters.is_empty());
        file.content.push(0xff);
        assert!(read(&file, None).expect("receiver parse").is_none());
    }
}
