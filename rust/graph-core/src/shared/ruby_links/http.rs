//! Ruby fetch also reads environment variables, hashes and caches.
//! Choose the request target from the receiver and method together.
use super::{literals::plain, HashMap, Node};

#[derive(Default)]
pub(super) struct Bindings {
    scopes: Vec<Scope>,
    namespaces: Vec<Namespace>,
    // Visit the entire right side with the incoming bindings.
    pending: Vec<Assignment>,
    sessions: std::collections::HashSet<usize>,
}

struct Assignment {
    depth: usize,
    end: usize,
    targets: Vec<(String, Value)>,
}

// Reopened classes share their declarations. The active lexical stack,
// rather than the qualified class name, determines the enclosing scopes.
#[derive(Default)]
struct Namespace {
    children: HashMap<String, usize>,
    declarations: HashMap<String, Value>,
}

struct Scope {
    namespace: Option<usize>,
    method: bool,
    end: usize,
    block: bool,
    flow: Option<Box<Flow>>,
    values: HashMap<String, Value>,
}

// Each arm sees the same incoming bindings. Only its writes are stored.
// Count writes per name so a wide case does not rescan all earlier arms.
#[derive(Default)]
struct Flow {
    alternatives: Vec<usize>,
    paths: usize,
    writes: HashMap<String, (Value, usize)>,
    exits: bool,
    is_loop: bool,
    jumped: bool,
    guard: Option<String>,
}

impl Flow {
    fn finish_arm(&mut self, values: &mut HashMap<String, Value>) {
        if std::mem::take(&mut self.exits) {
            values.clear();
            return;
        }
        self.paths += 1;
        for (name, value) in values.drain() {
            let (prior, count) = self
                .writes
                .entry(name)
                .or_insert_with(|| (value.clone(), 0));
            if *prior != value {
                *prior = Value::Unknown;
            }
            *count += 1;
        }
    }

    fn for_node(n: Node, src: &[u8]) -> Option<(Self, usize)> {
        let mut end = n.end();
        let mut flow = Self::default();
        match n.ty() {
            b"if" | b"unless" | b"elsif" | b"if_modifier" | b"unless_modifier" | b"conditional" => {
                if let Some(other) = n.field(b"alternative") {
                    flow.alternatives.push(other.start());
                } else {
                    // With no else, the path that skips the body keeps its input.
                    flow.paths = 1;
                    if let Some(test) = n.field(b"condition").and_then(unwrapped) {
                        let guard = match n.ty() {
                            b"unless" | b"unless_modifier" => Some(test),
                            _ if test.ty() == b"call"
                                && test
                                    .field(b"method")
                                    .is_some_and(|m| m.text(src) == b"nil?") =>
                            {
                                test.field(b"receiver")
                            }
                            _ => None,
                        };
                        flow.guard = guard
                            .filter(|v| variable(*v))
                            .map(|v| v.text_str(src).to_owned());
                    }
                }
            }
            b"while" | b"until" | b"for" | b"while_modifier" | b"until_modifier" => {
                // Only a begin/end modifier executes its body before the test.
                flow.is_loop = true;
                let post = matches!(n.ty(), b"while_modifier" | b"until_modifier")
                    && n.field(b"body").is_some_and(|b| b.ty() == b"begin");
                flow.paths = usize::from(!post);
            }
            b"case" => {
                let mut first = true;
                flow.paths = 1;
                for child in n.children() {
                    match child.ty() {
                        b"when" if first => first = false,
                        b"when" => flow.alternatives.push(child.start()),
                        b"else" => {
                            flow.alternatives.push(child.start());
                            flow.paths = 0;
                        }
                        _ => {}
                    }
                }
            }
            b"begin" | b"body_statement" => {
                for child in n.children() {
                    if child.ty() == b"return" {
                        flow.exits = true;
                    } else if child.ty() == b"ensure" {
                        // Cleanup runs on the joined state, outside the last rescue.
                        end = child.start();
                    } else if child.ty() == b"rescue" {
                        flow.alternatives.push(child.start());
                    }
                }
                if flow.alternatives.is_empty() {
                    return None;
                }
            }
            _ => return None,
        }
        flow.alternatives.reverse();
        Some((flow, end))
    }
}

#[derive(Clone, PartialEq)]
enum Value {
    Client,
    NetHttpClass,
    Text(String),
    Unknown,
}

fn variable(node: Node) -> bool {
    matches!(
        node.ty(),
        b"identifier" | b"instance_variable" | b"class_variable" | b"global_variable"
    )
}

fn client_name(name: &str) -> bool {
    // Only the name heuristic ignores sigils. Binding keys retain them.
    let name = name.trim_start_matches(['@', '$']);
    matches!(
        name,
        "client"
            | "http"
            | "http_client"
            | "api_client"
            | "HTTP"
            | "HTTPX"
            | "Net::HTTP"
            | "Faraday"
            | "HTTParty"
            | "RestClient"
            | "Excon"
            | "Typhoeus"
            | "HttpClient"
            | "HTTPClient"
            | "ApiClient"
            | "APIClient"
            | "WebClient"
    ) || name.ends_with("HttpClient")
        || name.ends_with("HTTPClient")
        || name.ends_with("ApiClient")
}

// Parentheses around one expression preserve its value. A sequence
// can change bindings, so do not select an expression from it.
fn unwrapped(mut node: Node) -> Option<Node> {
    while node.ty() == b"parenthesized_statements" {
        let mut expressions = node.children().into_iter().filter(|n| n.ty() != b"comment");
        node = expressions.next()?;
        if expressions.next().is_some() {
            return None;
        }
    }
    Some(node)
}

pub(super) struct Target {
    first: Node,
    host_path: Option<Node>,
}

// Components are stored leaf first. A leading :: starts at the file root.
fn constant_path(mut node: Node) -> Option<(bool, Vec<Node>)> {
    let mut names = Vec::new();
    while node.ty() == b"scope_resolution" {
        names.push(node.field(b"name")?);
        let Some(parent) = node.field(b"scope") else {
            return Some((true, names));
        };
        node = parent;
    }
    if node.ty() != b"constant" {
        return None;
    }
    names.push(node);
    Some((false, names))
}

impl Bindings {
    // Methods read constants when invoked. Collect declarations once from
    // the existing tree, skipping method bodies. Initializers themselves
    // still see only earlier bindings, just like immediate calls.
    pub(super) fn for_file(root: Node, src: &[u8]) -> Self {
        let mut scan = Self::default();
        scan.namespaces.push(Namespace::default());
        if src.contains(&b'=') {
            let mut stack = vec![(root, true)];
            while let Some((node, direct)) = stack.pop() {
                if matches!(node.ty(), b"method" | b"singleton_method") {
                    continue;
                }
                scan.visit(node, src, Some(direct));
                let direct = direct
                    && matches!(
                        node.ty(),
                        b"program" | b"body_statement" | b"class" | b"module"
                    );
                for child in node.children().into_iter().rev() {
                    stack.push((child, direct));
                }
            }
        }
        Self {
            namespaces: scan.namespaces,
            ..Self::default()
        }
    }

    fn owner(&self) -> usize {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.namespace)
            .unwrap_or(0)
    }

    // Class variables belong to the declaring class, not enclosing
    // modules. Globals share the file root. Method writes stay local to
    // that execution path since the order of calls is unknown.
    fn shared_owner(&self, node: Node) -> Option<usize> {
        match node.ty() {
            b"class_variable" => Some(self.owner()),
            b"global_variable" => Some(0),
            _ => None,
        }
    }

    fn child(&mut self, parent: usize, key: String) -> usize {
        let id = self.namespaces.len();
        let scope = *self.namespaces[parent].children.entry(key).or_insert(id);
        if scope == id {
            self.namespaces.push(Namespace::default());
        }
        scope
    }

    fn namespace(&mut self, node: Node, src: &[u8]) -> Option<usize> {
        match node.ty() {
            b"program" => Some(0),
            b"class" | b"module" => self.namespace_path(node.field(b"name")?, src),
            b"singleton_class" => Some(self.child(self.owner(), format!("#{}", node.start()))),
            _ => None,
        }
    }

    fn namespace_path(&mut self, node: Node, src: &[u8]) -> Option<usize> {
        let (absolute, mut names) = constant_path(node)?;
        let mut owner = if absolute { 0 } else { self.owner() };
        while let Some(name) = names.pop() {
            owner = self.child(owner, name.text_str(src).to_owned());
        }
        Some(owner)
    }

    fn declare(&mut self, owner: usize, name: &str, value: Value) {
        self.namespaces[owner]
            .declarations
            .entry(name.to_owned())
            .and_modify(|old| {
                if *old != value {
                    *old = Value::Unknown;
                }
            })
            .or_insert(value);
    }

    fn expire(&mut self, at: usize, keep: usize) {
        while self.scopes.len() > keep && self.scopes.last().is_some_and(|s| s.end <= at) {
            let Some(mut scope) = self.scopes.pop() else {
                break;
            };
            if let Some(mut flow) = scope.flow {
                flow.finish_arm(&mut scope.values);
                if flow.paths == 0 {
                    self.exit_arm();
                }
                for (name, (mut value, count)) in flow.writes {
                    if count < flow.paths {
                        let same = match self.incoming(&name) {
                            Some(old) => *old == value,
                            None => {
                                !flow.is_loop
                                    && value == Value::Client
                                    && (client_name(&name) || flow.guard.as_ref() == Some(&name))
                            }
                        };
                        if !same {
                            value = Value::Unknown;
                        }
                    }
                    self.assign(name, value);
                }
            }
        }
    }

    fn incoming(&self, name: &str) -> Option<&Value> {
        for scope in self.scopes.iter().rev() {
            if let Some(value) = scope.values.get(name) {
                return Some(value);
            }
            if !scope.block {
                if scope.method {
                    let owner = if name.starts_with("@@") {
                        self.owner()
                    } else if name.starts_with('$') {
                        0
                    } else {
                        return None;
                    };
                    return self.namespaces[owner].declarations.get(name);
                }
                if !name.starts_with('$') {
                    break;
                }
            }
        }
        None
    }

    fn exit_arm(&mut self) {
        if let Some(flow) = self.scopes.last_mut().and_then(|s| s.flow.as_mut()) {
            flow.exits = true;
        }
    }

    fn assign(&mut self, name: String, mut value: Value) {
        // A jump can bypass later writes in the same iteration.
        if self
            .scopes
            .last()
            .and_then(|s| s.flow.as_ref())
            .is_some_and(|f| f.jumped)
            && self.incoming(&name) != Some(&value)
        {
            value = Value::Unknown;
        }
        // A block or loop might never run. Record a conflicting capture
        // in the nearest arm, without changing the input of sibling arms.
        // Parameters and block locals stop the search at their own scope.
        if let Some(index) = self
            .scopes
            .iter()
            .rposition(|s| !s.block || s.flow.is_some() || s.values.contains_key(&name))
        {
            if index + 1 < self.scopes.len() {
                let changed = match self.incoming(&name) {
                    Some(old) => *old != value,
                    None => name.starts_with(['@', '$']) || client_name(&name),
                };
                if changed {
                    self.scopes[index]
                        .values
                        .insert(name.clone(), Value::Unknown);
                }
            }
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.values.insert(name, value);
        }
    }

    pub(super) fn enter(&mut self, n: Node, src: &[u8]) {
        self.visit(n, src, None);
    }

    fn visit(&mut self, n: Node, src: &[u8], declaration: Option<bool>) {
        while self.pending.last().is_some_and(|a| a.end <= n.start()) {
            if let Some(assignment) = self.pending.pop() {
                // A conditional RHS can end at the same byte as the
                // assignment and its enclosing arm. Close only RHS scopes.
                self.expire(assignment.end, assignment.depth);
                for (name, value) in assignment.targets {
                    self.assign(name, value);
                }
            }
        }
        self.expire(n.start(), 0);
        if let Some(scope) = self.scopes.last_mut() {
            if let Some(flow) = &mut scope.flow {
                if flow.alternatives.last() == Some(&n.start()) {
                    flow.alternatives.pop();
                    flow.finish_arm(&mut scope.values);
                }
            }
        }
        if let Some((flow, end)) = Flow::for_node(n, src) {
            let mut values = HashMap::new();
            if let Some(pattern) = n.field(b"pattern").filter(|_| n.ty() == b"for") {
                // The iteration variable is assigned from the collection.
                let mut names = vec![pattern];
                while let Some(v) = names.pop() {
                    if variable(v) {
                        values.insert(v.text_str(src).to_owned(), Value::Unknown);
                    } else if matches!(
                        v.ty(),
                        b"left_assignment_list"
                            | b"destructured_left_assignment"
                            | b"rest_assignment"
                    ) {
                        names.extend(v.children());
                    }
                }
            }
            self.scopes.push(Scope {
                namespace: None,
                method: false,
                block: true,
                end,
                values,
                flow: Some(Box::new(flow)),
            });
            return;
        }
        match n.ty() {
            // Only an unconditional return directly in this arm prevents
            // fallthrough. A short-circuit operand may not execute. Loop
            // jumps can still leave writes visible after the loop.
            b"then" | b"else" if n.children().iter().any(|c| c.ty() == b"return") => {
                self.exit_arm();
            }
            b"break" | b"next" => {
                for scope in self.scopes.iter_mut().rev() {
                    let Some(flow) = &mut scope.flow else { break };
                    if flow.is_loop {
                        flow.jumped = true;
                        break;
                    }
                }
            }
            b"call" if self.session(n, src) => {
                if let Some(block) = n.field(b"block") {
                    self.sessions.insert(block.start());
                }
            }
            b"method" | b"singleton_method" | b"singleton_class" | b"class" | b"module"
            | b"program" | b"block" | b"do_block" | b"lambda" => {
                let block = matches!(n.ty(), b"block" | b"do_block" | b"lambda");
                let yields_client = self.sessions.remove(&n.start());
                // Parameter defaults execute inside the method's lexical scope.
                let namespace = self.namespace(n, src);
                self.scopes.push(Scope {
                    namespace,
                    method: matches!(n.ty(), b"method" | b"singleton_method" | b"lambda"),
                    end: n.end(),
                    block,
                    flow: None,
                    values: HashMap::new(),
                });
                let mut values = HashMap::new();
                if let Some(params) = n.field(b"parameters") {
                    for (i, p) in params.children().into_iter().enumerate() {
                        if p.ty() == b"identifier" {
                            let name = p.text_str(src);
                            let client = if block {
                                yields_client && i == 0
                            } else {
                                client_name(name)
                            };
                            values.insert(
                                name.to_owned(),
                                if client {
                                    Value::Client
                                } else {
                                    Value::Unknown
                                },
                            );
                        } else if let Some(name) = p.field(b"name") {
                            let name = name.text_str(src);
                            let value = match p.field(b"value") {
                                Some(default) => self.value(default, src),
                                None if !block
                                    && p.ty() == b"keyword_parameter"
                                    && client_name(name) =>
                                {
                                    Value::Client
                                }
                                None => Value::Unknown,
                            };
                            values.insert(name.to_owned(), value);
                        }
                    }
                }
                if let Some(scope) = self.scopes.last_mut() {
                    scope.values = values;
                }
            }
            b"assignment" | b"operator_assignment" => {
                let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) else {
                    return;
                };
                let multiple = left.ty() == b"left_assignment_list";
                let lhs = if multiple {
                    left.children()
                } else {
                    vec![left]
                };
                let rhs = if multiple {
                    right.children()
                } else {
                    vec![right]
                };
                let initialize = n.ty() == b"operator_assignment"
                    && n.field(b"operator")
                        .is_some_and(|op| op.text(src) == b"||=");
                let exact = n.ty() == b"assignment"
                    && (!multiple
                        || matches!(right.ty(), b"right_assignment_list" | b"array")
                            && lhs.len() == rhs.len());
                let mut targets = Vec::new();
                for (i, l) in lhs.into_iter().enumerate() {
                    if l.ty() == b"scope_resolution" && declaration.is_some() {
                        // A qualified write can invalidate an earlier declaration.
                        let owner = match l.field(b"scope") {
                            Some(scope) => self.namespace_path(scope, src),
                            None => Some(0),
                        };
                        if let (Some(owner), Some(name)) = (owner, l.field(b"name")) {
                            self.declare(owner, name.text_str(src), Value::Unknown);
                        }
                    }
                    if variable(l) || l.ty() == b"constant" {
                        let mut value = if initialize {
                            // A known prior non-client cannot become a client
                            // just because a fallback constructor is present.
                            match self.lookup(l, src) {
                                Some(Value::Client) => Value::Client,
                                Some(Value::NetHttpClass) => Value::NetHttpClass,
                                Some(_) => Value::Unknown,
                                None if self.net_http_class(right, src) => Value::NetHttpClass,
                                None if self.client(right, src) => Value::Client,
                                None => Value::Unknown,
                            }
                        } else if exact {
                            self.value(rhs[i], src)
                        } else {
                            Value::Unknown
                        };
                        let name = l.text_str(src);
                        if let Some(direct) = declaration {
                            let owner = if l.ty() == b"constant" {
                                Some(self.owner())
                            } else {
                                self.shared_owner(l)
                            };
                            if let Some(id) = owner {
                                if !direct
                                    || n.has_error()
                                    || (n.ty() != b"assignment"
                                        && (!initialize || l.ty() == b"constant"))
                                {
                                    value = Value::Unknown;
                                }
                                self.declare(id, name, value.clone());
                            }
                        }
                        targets.push((name.to_owned(), value));
                    }
                }
                if !targets.is_empty() {
                    self.pending.push(Assignment {
                        depth: self.scopes.len(),
                        end: n.end(),
                        targets,
                    });
                }
            }
            _ => {}
        }
    }

    fn lookup(&self, n: Node, src: &[u8]) -> Option<&Value> {
        let name = n.text_str(src);
        if matches!(n.ty(), b"constant" | b"scope_resolution")
            && self.scopes.iter().rev().any(|scope| scope.method)
        {
            let mut owners = self.scopes.iter().rev().filter_map(|s| s.namespace);
            if n.ty() == b"constant" {
                for id in owners {
                    let ns = &self.namespaces[id];
                    if let Some(value) = ns.declarations.get(name) {
                        return Some(value);
                    }
                    // A nested class or module also binds its name. Never
                    // inherit an unrelated string from an outer scope.
                    if ns.children.contains_key(name) {
                        return Some(&Value::Unknown);
                    }
                }
                return None;
            }
            let (absolute, mut path) = constant_path(n)?;
            let leaf = path.remove(0);
            let mut owner = if absolute {
                0
            } else {
                let first = path.pop()?.text_str(src);
                let parent = owners.find(|&id| {
                    let ns = &self.namespaces[id];
                    ns.declarations.contains_key(first) || ns.children.contains_key(first)
                })?;
                if self.namespaces[parent].declarations.contains_key(first) {
                    return Some(&Value::Unknown);
                }
                *self.namespaces[parent].children.get(first)?
            };
            while let Some(component) = path.pop() {
                owner = *self.namespaces[owner]
                    .children
                    .get(component.text_str(src))?;
            }
            let ns = &self.namespaces[owner];
            let name = leaf.text_str(src);
            return ns
                .declarations
                .get(name)
                .or_else(|| ns.children.contains_key(name).then_some(&Value::Unknown));
        }
        if n.ty() == b"constant" {
            return self
                .scopes
                .iter()
                .rev()
                .find_map(|scope| scope.values.get(name));
        }
        self.incoming(name)
    }

    fn session(&self, n: Node, src: &[u8]) -> bool {
        n.field(b"method").is_some_and(|m| m.text(src) == b"start")
            && n.field(b"receiver")
                .is_some_and(|r| self.net_http_class(r, src))
    }

    fn net_http_class(&self, n: Node, src: &[u8]) -> bool {
        let Some(n) = unwrapped(n) else { return false };
        match n.ty() {
            b"scope_resolution" => self.lookup(n, src).map_or_else(
                || matches!(n.text(src), b"Net::HTTP" | b"::Net::HTTP"),
                |v| matches!(v, Value::NetHttpClass),
            ),
            kind if variable(n) || kind == b"constant" => {
                matches!(self.lookup(n, src), Some(Value::NetHttpClass))
            }
            _ => false,
        }
    }

    fn value(&self, n: Node, src: &[u8]) -> Value {
        // An assignment can take the result of a conditional expression.
        // Only inspect single-expression arms, without replaying their writes.
        if !matches!(n.ty(), b"if" | b"unless" | b"conditional" | b"case") {
            return self.simple_value(n, src);
        }
        let mut todo = vec![n];
        let mut result = None;
        while let Some(part) = todo.pop() {
            match part.ty() {
                b"if" | b"unless" | b"elsif" | b"conditional" => {
                    let (Some(yes), Some(no)) =
                        (part.field(b"consequence"), part.field(b"alternative"))
                    else {
                        return Value::Unknown;
                    };
                    todo.extend([yes, no]);
                }
                b"case" => {
                    let mut default = false;
                    for arm in part.children() {
                        if arm.ty() == b"else" {
                            default = true;
                            todo.push(arm);
                        } else if arm.ty() == b"when" {
                            let Some(body) = arm.field(b"body") else {
                                return Value::Unknown;
                            };
                            todo.push(body);
                        }
                    }
                    if !default {
                        return Value::Unknown;
                    }
                }
                b"then" | b"else" => {
                    let mut body = part.children().into_iter().filter(|v| v.ty() != b"comment");
                    let (Some(expr), None) = (body.next(), body.next()) else {
                        return Value::Unknown;
                    };
                    todo.push(expr);
                }
                b"return" | b"next" | b"break" => {}
                _ => {
                    let value = self.simple_value(part, src);
                    if result.as_ref().is_some_and(|old| *old != value) {
                        return Value::Unknown;
                    }
                    result = Some(value);
                }
            }
        }
        result.unwrap_or(Value::Unknown)
    }

    fn simple_value(&self, n: Node, src: &[u8]) -> Value {
        if self.net_http_class(n, src) {
            return Value::NetHttpClass;
        }
        if self.client(n, src) {
            return Value::Client;
        }
        // Only propagate complete literal bindings. Partial paths can be
        // useful at a request site, but cannot safely seed another value.
        self.path(n, src, true).map_or(Value::Unknown, Value::Text)
    }

    fn client(&self, n: Node, src: &[u8]) -> bool {
        let Some(mut n) = unwrapped(n) else {
            return false;
        };
        while n.ty() == b"call" {
            if self.session(n, src) {
                return n.field(b"block").is_none();
            }
            let (Some(method), Some(receiver)) =
                (n.field(b"method"), n.field(b"receiver").and_then(unwrapped))
            else {
                return false;
            };
            if receiver.ty() == b"self" && n.field(b"arguments").is_none() {
                return client_name(method.text_str(src));
            }
            // Only follow client-preserving operations to a recognized
            // receiver. A result of get or fetch is not another client.
            match method.text(src) {
                b"new" if variable(receiver) => return self.net_http_class(receiver, src),
                b"new" if matches!(receiver.ty(), b"constant" | b"scope_resolution") => {}
                b"persistent" | b"headers" | b"timeout" | b"follow" | b"auth" | b"basic_auth"
                | b"cookies" | b"via" | b"accept" | b"use" | b"with" | b"plugin"
                    if n.field(b"block").is_none() => {}
                _ => return false,
            }
            n = receiver;
        }
        if !variable(n) && !matches!(n.ty(), b"constant" | b"scope_resolution") {
            return false;
        }
        self.lookup(n, src).map_or_else(
            || client_name(n.text_str(src).trim_start_matches("::")),
            |v| matches!(v, Value::Client | Value::NetHttpClass),
        )
    }

    pub(super) fn request(&self, call: Node, src: &[u8]) -> Option<(&'static str, Target)> {
        let verb = call.field(b"method")?.text(src);
        let method = match verb {
            b"fetch" | b"get" | b"get_response" => "GET",
            b"post" => "POST",
            b"put" => "PUT",
            b"patch" => "PATCH",
            b"delete" => "DELETE",
            b"head" => "HEAD",
            _ => return None,
        };
        let receiver = call.field(b"receiver")?;
        if !self.client(receiver, src) {
            return None;
        }
        let mut args = call
            .field(b"arguments")?
            .children()
            .into_iter()
            .filter(|c| !matches!(c.ty(), b"comment" | b"block_argument"));
        let first = unwrapped(args.next()?)?;
        // Only these class methods accept (host, path, optional port).
        // The URI overload takes optional headers. Instance requests,
        // fetch defaults and write bodies never supply a second target.
        let host_path = if matches!(verb, b"get" | b"get_response")
            && self.net_http_class(receiver, src)
            && !matches!(first.ty(), b"splat_argument" | b"pair")
            && !uri_call(first, src)
        {
            args.next()
                .and_then(unwrapped)
                .filter(|arg| !matches!(arg.ty(), b"hash" | b"pair" | b"hash_splat_argument"))
        } else {
            None
        };
        Some((method, Target { first, host_path }))
    }

    pub(super) fn request_path(&self, target: Target, src: &[u8]) -> Option<String> {
        if let Some(path) = self.path(target.first, src, false).filter(|path| {
            path.starts_with('/') || path.starts_with("http://") || path.starts_with("https://")
        }) {
            return Some(path);
        }
        self.path(target.host_path?, src, false)
            .filter(|path| path.starts_with('/'))
    }

    // Peel only transparent wrappers. In particular, a nested key lookup
    // cannot supply a literal from its argument list.
    fn path(&self, n: Node, src: &[u8], binding: bool) -> Option<String> {
        let mut parts = vec![n];
        let mut path = String::new();
        while let Some(part) = parts.pop() {
            // Bound propagation through repeated concatenations of aliases.
            if path.len() > 8192 {
                return None;
            }
            let part = unwrapped(part)?;
            match part.ty() {
                b"binary" if part.field(b"operator")?.text(src) == b"+" => {
                    parts.push(part.field(b"right")?);
                    parts.push(part.field(b"left")?);
                    continue;
                }
                b"chained_string" => {
                    parts.extend(
                        part.children()
                            .into_iter()
                            .rev()
                            .filter(|c| c.ty() != b"comment"),
                    );
                    continue;
                }
                b"call" => {
                    let method = part.field(b"method")?.text(src);
                    let receiver = part.field(b"receiver").and_then(unwrapped);
                    if method == b"join" && receiver.is_some_and(|r| r.ty() == b"array") {
                        join_array(self, part, receiver?, src, &mut path)?;
                        continue;
                    }
                    if method == b"freeze" && part.field(b"arguments").is_none() {
                        parts.push(receiver?);
                        continue;
                    }
                    if uri_call(part, src) {
                        parts.push(
                            part.field(b"arguments")?
                                .children()
                                .into_iter()
                                .find(|n| n.ty() != b"comment")?,
                        );
                        continue;
                    }
                }
                kind if variable(part) || matches!(kind, b"constant" | b"scope_resolution") => {
                    // Missing names can leave a usable literal prefix or suffix.
                    // A bound nonliteral constant must not expose a partial route.
                    match self.lookup(part, src) {
                        Some(Value::Text(value)) => {
                            path.push_str(value);
                            continue;
                        }
                        Some(_) if matches!(part.ty(), b"constant" | b"scope_resolution") => {
                            return None
                        }
                        _ => {}
                    }
                }
                b"string" => {
                    if let Some(value) = plain(part, src) {
                        path.push_str(&value);
                        continue;
                    }
                    if binding {
                        return None;
                    }
                    for child in part.children() {
                        match child.ty() {
                            b"string_content" => path.push_str(child.text_str(src)),
                            b"interpolation" if path.is_empty() => {}
                            b"interpolation" if path.contains('?') => {
                                path.truncate(path.find('?')?);
                                break;
                            }
                            b"interpolation" if child.children().into_iter().all(variable) => {
                                path.push_str(child.text_str(src))
                            }
                            _ => break,
                        }
                    }
                    continue;
                }
                _ => {}
            }
            if binding {
                return None;
            }
            if !path.is_empty() {
                break;
            }
        }
        (!path.is_empty() && path.len() <= 8192).then_some(path)
    }
}

fn uri_call(call: Node, src: &[u8]) -> bool {
    if call.ty() != b"call" {
        return false;
    }
    let Some(method) = call.field(b"method") else {
        return false;
    };
    let receiver = call.field(b"receiver");
    match method.text(src) {
        b"URI" => receiver.is_none(),
        b"parse" => receiver
            .and_then(unwrapped)
            .is_some_and(|r| matches!(r.text(src), b"URI" | b"::URI")),
        _ => false,
    }
}

// Accept only a literal array and an optional literal separator. A
// dynamic item cannot be dropped without inventing a different URL.
fn join_array(
    bindings: &Bindings,
    call: Node,
    array: Node,
    src: &[u8],
    path: &mut String,
) -> Option<()> {
    let literal = |node: Node| {
        let node = unwrapped(node)?;
        if matches!(node.ty(), b"constant" | b"scope_resolution") {
            match bindings.lookup(node, src) {
                Some(Value::Text(value)) => Some(std::borrow::Cow::Borrowed(value.as_str())),
                _ => None,
            }
        } else {
            plain(node, src)
        }
    };
    if call.field(b"block").is_some() {
        return None;
    }
    let mut args = call
        .field(b"arguments")
        .into_iter()
        .flat_map(|n| n.children())
        .filter(|c| c.ty() != b"comment");
    let separator = match args.next() {
        Some(arg) => literal(arg)?,
        None => "".into(),
    };
    if args.next().is_some() {
        return None;
    }
    for (i, item) in array
        .children()
        .into_iter()
        .filter(|c| c.ty() != b"comment")
        .enumerate()
    {
        let value = literal(item)?;
        let sep = if i == 0 { "" } else { separator.as_ref() };
        if path.len() + sep.len() + value.len() > 8192 {
            return None;
        }
        path.push_str(sep);
        path.push_str(&value);
    }
    Some(())
}
