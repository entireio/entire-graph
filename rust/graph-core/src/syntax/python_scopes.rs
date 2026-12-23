//! Lexical visibility of bare calls through Python imports. Bindings are
//! position-sensitive, but a function's local declarations shadow outer
//! bindings throughout the function, even before the first assignment.
use super::{tree_sitter_python, ts_node_start_point, ts_tree_root_node, Node, Parser, Symbol};
use std::collections::{HashMap, HashSet};

pub(crate) struct AttributeCall {
    pub(crate) typ: String,
    pub(crate) module: String,
    pub(crate) field: String,
    pub(crate) method: String,
    pub(crate) same_method: bool,
}

#[derive(Default)]
pub(crate) struct Scopes {
    pub(crate) malformed: bool,
    // Owner and absolute opening parenthesis identify a selector even
    // when the same name is rebound between two calls in one function.
    imported_receivers: HashMap<String, HashMap<usize, usize>>,
    receiver_imports: Vec<(String, String)>,
    pub(crate) attribute_calls: HashMap<String, Vec<AttributeCall>>,
    calls: HashMap<String, HashMap<String, Vec<(String, String)>>>,
    generic: HashMap<String, HashMap<String, bool>>,
}

impl Scopes {
    pub(crate) fn new(source: &str, symbols: &[Symbol]) -> Self {
        Self::with_singletons(source, symbols, |_, _, _| {})
    }

    pub(crate) fn with_singletons(
        source: &str,
        symbols: &[Symbol],
        mut emit: impl FnMut(&str, &str, &str),
    ) -> Self {
        let mut state = Self::default();
        let mut parser = Parser::new(unsafe { tree_sitter_python() });
        let Some(tree) = parser.parse(source.as_bytes()) else {
            return state;
        };
        let tree = super::reparse::recover(
            &mut parser,
            tree,
            source.as_bytes(),
            super::Language::Python,
        );
        let root = unsafe { ts_tree_root_node(tree.0) };
        if root.has_error() {
            state.malformed = true;
            return state;
        }
        let mut walker = Walker {
            source,
            symbols,
            frames: vec![Frame::default()],
            calls: Vec::new(),
            selectors: Vec::new(),
        };
        walker.collect(root);
        // Top-level constructor assignments are useful across modules only
        // while no other assignment, import or declaration can replace them.
        for stmt in root
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"expression_statement")
        {
            let Some(assignment) = stmt
                .children()
                .into_iter()
                .find(|n| n.ty() == b"assignment")
            else {
                continue;
            };
            let Some(lhs) = assignment
                .field(b"left")
                .filter(|n| n.ty() == b"identifier")
            else {
                continue;
            };
            let Some(ctor) = assignment
                .field(b"right")
                .filter(|n| n.ty() == b"call")
                .and_then(|n| n.field(b"function"))
                .filter(|n| n.ty() == b"identifier")
            else {
                continue;
            };
            let name = walker.text(lhs);
            let ty = walker.text(ctor);
            if ty.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                && walker.frames[0]
                    .bindings
                    .get(name)
                    .is_some_and(|writes| writes.len() == 1)
                && !walker
                    .frames
                    .iter()
                    .any(|frame| frame.globals.contains(name) && frame.bindings.contains_key(name))
            {
                // A non-import can also be a reassignment, a function, or
                // an unbound name. Only export a single class or import
                // visible at creation. Later writes cannot change the object.
                let mut visible = walker.frames[0]
                    .bindings
                    .get(ty)
                    .into_iter()
                    .flatten()
                    .filter(|(at, _)| *at <= ctor.start())
                    .map(|(_, binding)| *binding);
                match (visible.next(), visible.next()) {
                    (Some(Binding::Class), None) => emit(name, ty, ""),
                    (Some(Binding::Import((original, module))), None) => {
                        emit(name, original, module)
                    }
                    // An unknown constructor still produces an object.
                    // Retain that fact so the import resolver cannot treat
                    // the instance name as a module alias.
                    _ => emit(name, "", ""),
                }
            }
        }
        state.attribute_calls = walker.attribute_calls();
        // A long import path may be used by many selectors. Keep one
        // owned copy of a binding, not both strings at every call site.
        let mut imports = HashMap::new();
        for &(frame, receiver, at, open) in &walker.selectors {
            if let Some((member, module)) = walker.lookup(frame, receiver, at, true).0 {
                let binding = imports.entry((member, module)).or_insert_with(|| {
                    let id = state.receiver_imports.len();
                    state
                        .receiver_imports
                        .push((member.to_owned(), module.to_owned()));
                    id
                });
                state
                    .imported_receivers
                    .entry(walker.frames[frame].owner.to_owned())
                    .or_default()
                    .insert(open, *binding);
            }
        }
        for (frame, name, pos) in &walker.calls {
            let (binding, generic) = walker.lookup(*frame, name, *pos, false);
            let owner = walker.frames[*frame].owner;
            // A name can be called several times with different bindings. One
            // unshadowed site is enough to allow ordinary workspace resolution.
            *state
                .generic
                .entry(owner.to_owned())
                .or_default()
                .entry((*name).to_owned())
                .or_default() |= generic;
            if let Some((target, module)) = binding {
                let targets = state
                    .calls
                    .entry(owner.to_owned())
                    .or_default()
                    .entry((*name).to_owned())
                    .or_default();
                if !targets.iter().any(|(t, m)| t == target && m == module) {
                    targets.push((target.to_owned(), module.to_owned()));
                }
            }
        }
        state
    }

    // The definition itself looks like a call to the text scanner.
    pub(crate) fn method_calls_name(&self, s: &Symbol, name: &str, file: &[Symbol]) -> bool {
        s.kind == "method"
            && (self.generic.get(&s.id).and_then(|m| m.get(name)) == Some(&true)
                && file.iter().any(|t| {
                    t.name == name && t.kind == "function" && !t.local && t.container_id.is_empty()
                })
                || !self.targets(Some(s), name).is_empty())
    }

    pub(crate) fn imported_receiver(&self, owner: &str, open: usize) -> Option<(&str, &str)> {
        let id = self.imported_receivers.get(owner)?.get(&open)?;
        let (member, module) = &self.receiver_imports[*id];
        Some((member, module))
    }
    pub(crate) fn generic_allowed(&self, from: Option<&Symbol>, local: &str) -> bool {
        self.generic
            .get(from.map_or("", |s| s.id.as_str()))
            .and_then(|owner| owner.get(local))
            .copied()
            .unwrap_or(true)
    }

    pub(crate) fn targets(&self, from: Option<&Symbol>, local: &str) -> &[(String, String)] {
        self.calls
            .get(from.map_or("", |s| s.id.as_str()))
            .and_then(|owner| owner.get(local))
            .map_or(&[], Vec::as_slice)
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Kind {
    #[default]
    Module,
    Function,
    Header,
    Class,
    Comprehension,
}

type Imported<'a> = (&'a str, &'a str);
#[derive(Clone, Copy)]
enum Binding<'a> {
    Class,
    Import(Imported<'a>),
    Module(&'a str),
    Other,
}

#[derive(Default)]
struct Frame<'a> {
    method: Option<(&'a Symbol, Node, usize)>,
    attribute_owner: Option<usize>,
    attributes: Vec<(Node, usize)>,
    parent: Option<usize>,
    owner: &'a str,
    kind: Kind,
    bindings: HashMap<&'a str, Vec<(usize, Binding<'a>)>>,
    globals: HashSet<&'a str>,
    nonlocals: HashSet<&'a str>,
    // The class body sees the old outer binding. Deferred code in a method
    // skips the class frame and sees the new class.
    class_name: Option<(&'a str, usize)>,
}

struct Walker<'a> {
    source: &'a str,
    symbols: &'a [Symbol],
    frames: Vec<Frame<'a>>,
    calls: Vec<(usize, &'a str, usize)>,
    selectors: Vec<(usize, &'a str, usize, usize)>,
}

impl<'a> Walker<'a> {
    fn text(&self, n: Node) -> &'a str {
        &self.source[n.start()..n.end()]
    }
    fn lookup(
        &self,
        mut i: usize,
        name: &str,
        pos: usize,
        receiver: bool,
    ) -> (Option<Imported<'a>>, bool) {
        let mut hidden = None;
        loop {
            let frame = &self.frames[i];
            if let Some(bindings) = frame.bindings.get(name) {
                for &(at, binding) in bindings.iter().rev() {
                    if at <= pos && hidden != Some((name, at)) {
                        // A visible local class is a constructor target even inside a
                        // closure. A later assignment or parameter hides it again.
                        return match binding {
                            Binding::Class => (None, true),
                            Binding::Import(member) => (Some(member), member.0 == name),
                            Binding::Module(module) if receiver => (Some(("", module)), false),
                            Binding::Module(_) | Binding::Other => (None, frame.owner.is_empty()),
                        };
                    }
                }
                if matches!(frame.kind, Kind::Function | Kind::Comprehension)
                    && !frame.globals.contains(name)
                    && !frame.nonlocals.contains(name)
                {
                    return (None, false);
                }
            }
            hidden = frame.class_name;
            i = if i != 0 && frame.globals.contains(name) {
                0
            } else {
                let Some(parent) = frame.parent else {
                    return (None, true);
                };
                parent
            };
        }
    }
    fn parent(&self, mut frame: usize) -> usize {
        while matches!(self.frames[frame].kind, Kind::Header | Kind::Class) {
            frame = self.frames[frame].parent.unwrap();
        }
        frame
    }
    fn child(&mut self, parent: usize, kind: Kind, owner: &'a str) -> usize {
        let index = self.frames.len();
        self.frames.push(Frame {
            parent: Some(parent),
            owner,
            kind,
            ..Default::default()
        });
        index
    }
    fn bind(&mut self, frame: usize, name: &'a str, at: usize, binding: Binding<'a>) {
        self.frames[frame]
            .bindings
            .entry(name)
            .or_default()
            .push((at, binding));
    }
    fn targets(&mut self, frame: usize, node: Option<Node>, at: usize, pattern: bool) {
        let mut stack: Vec<_> = node.into_iter().collect();
        while let Some(n) = stack.pop() {
            match n.ty() {
                b"identifier" => self.bind(frame, self.text(n), at, Binding::Other),
                b"attribute" if at != usize::MAX && self.self_field(n).is_some() => {
                    if let Some(owner) = self.frames[frame].attribute_owner {
                        self.frames[owner].attributes.push((n, frame));
                    }
                }
                b"case_pattern" | b"union_pattern" | b"as_pattern" | b"splat_pattern"
                    if pattern =>
                {
                    stack.extend(n.children())
                }
                b"dotted_name" if pattern => {
                    let c = n.children();
                    if c.len() == 1 {
                        stack.extend(c)
                    }
                }
                b"class_pattern" | b"dict_pattern" if pattern => stack.extend(
                    n.children()
                        .into_iter()
                        .filter(|n| matches!(n.ty(), b"case_pattern" | b"splat_pattern")),
                ),
                b"keyword_pattern" if pattern => stack.extend(n.children().into_iter().skip(1)),
                b"typed_parameter" | b"default_parameter" | b"typed_default_parameter" => {
                    stack.extend(n.children().into_iter().take(1))
                }
                b"parameters"
                | b"lambda_parameters"
                | b"tuple"
                | b"list"
                | b"expression_list"
                | b"pattern_list"
                | b"list_pattern"
                | b"tuple_pattern"
                | b"parenthesized_expression"
                | b"starred_expression"
                | b"list_splat_pattern"
                | b"dictionary_splat_pattern"
                | b"as_pattern_target" => stack.extend(n.children()),
                _ => {}
            }
        }
    }
    fn imports(&mut self, frame: usize, node: Node) {
        let from = node.ty() == b"import_from_statement";
        let module = node.field(b"module_name").map(Node::start);
        for item in node.children() {
            if Some(item.start()) == module
                || !matches!(item.ty(), b"dotted_name" | b"aliased_import")
            {
                continue;
            }
            let name = self.text(item.field(b"name").unwrap_or(item));
            let alias = item.field(b"alias").map(|n| self.text(n));
            let local = alias.unwrap_or_else(|| {
                if from {
                    name
                } else {
                    name.split('.').next().unwrap()
                }
            });
            self.bind(
                frame,
                local,
                node.start(),
                node.field(b"module_name").map_or(
                    Binding::Module(if alias.is_some() { name } else { local }),
                    |m| Binding::Import((name, self.text(m))),
                ),
            );
        }
    }

    fn self_field(&self, node: Node) -> Option<&'a str> {
        if node.ty() != b"attribute" || self.text(node.field(b"object")?) != "self" {
            return None;
        }
        Some(self.text(node.field(b"attribute")?))
    }

    // Only one write per class and field can infer a type. Outside __init__
    // a constructor only types later calls in its own method.
    fn attribute_calls(&self) -> HashMap<String, Vec<AttributeCall>> {
        let mut types = HashMap::new();
        let mut calls = Vec::new();
        for (frame_id, frame) in self.frames.iter().enumerate() {
            let Some((from, params, header)) = frame.method else {
                continue;
            };
            let params = params.children();
            let single = |name: &str| frame.bindings.get(name).is_some_and(|b| b.len() == 1);
            if !single("self") || !params.first().is_some_and(|n| self.text(*n) == "self") {
                continue;
            }
            // Method annotations use definition-scope bindings. A body import
            // cannot change the meaning of an earlier annotation.
            let resolve_type = |scope, node: Node| {
                let name = self.text(node);
                let module_bindings = self.frames[0].bindings.get(name).map_or(0, Vec::len);
                if module_bindings > 1 {
                    return None;
                }
                let (imported, generic) = self.lookup(scope, name, node.start(), false);
                if let Some(binding) = imported {
                    return Some(binding);
                }
                // A class can share the module's emitted owner but its
                // assignments still hide module classes in method headers.
                if scope == header
                    && self.frames[header].parent.is_some_and(|id| {
                        let parent = &self.frames[id];
                        parent.kind == Kind::Class
                            && parent.bindings.get(name).is_some_and(|events| {
                                events.iter().any(|(at, _)| *at <= node.start())
                            })
                    })
                {
                    return None;
                }
                (generic && module_bindings == 1).then_some((name, ""))
            };
            let mut annotations = HashMap::new();
            if from.name == "__init__" {
                for p in params.iter().skip(1) {
                    if let (Some(typ), Some(name)) = (p.field(b"type"), p.children().first()) {
                        if single(self.text(*name)) {
                            if let Some(binding) = resolve_type(header, typ) {
                                annotations.insert(self.text(*name), binding);
                            }
                        }
                    }
                }
            }
            for &(n, scope) in &frame.attributes {
                if n.ty() == b"call" {
                    if let Some(f) = n.field(b"function").filter(|f| f.ty() == b"attribute") {
                        if let (Some(field), Some(method)) = (
                            f.field(b"object").and_then(|o| self.self_field(o)),
                            f.field(b"attribute"),
                        ) {
                            calls.push((from, field, self.text(method), n.start()));
                        }
                    }
                    continue;
                }
                if n.ty() == b"attribute" {
                    // Ignore writes to a different self in a nested function.
                    let mut id = scope;
                    while id != frame_id
                        && !self.frames[id].bindings.contains_key("self")
                        && !self.frames[id].globals.contains("self")
                    {
                        id = self.frames[id].parent.unwrap();
                    }
                    if id == frame_id {
                        if let Some(field) = self.self_field(n) {
                            types.insert((from.container_id.as_str(), field), None);
                        }
                    }
                    continue;
                }
                let Some(field) = n.field(b"left").and_then(|l| self.self_field(l)) else {
                    continue;
                };
                let typ = n.field(b"right").and_then(|rhs| match rhs.ty() {
                    b"identifier" => annotations.get(self.text(rhs)).copied(),
                    b"call" => rhs
                        .field(b"function")
                        .filter(|c| {
                            c.ty() == b"identifier" && !frame.bindings.contains_key(self.text(*c))
                        })
                        .and_then(|c| resolve_type(frame_id, c)),
                    _ => None,
                });
                let local = (from.name != "__init__").then_some((&from.id, n.end()));
                types
                    .entry((from.container_id.as_str(), field))
                    .and_modify(|t| *t = None)
                    .or_insert(typ.map(|binding| (binding, local)));
            }
        }
        // A subclass with no initializer inherits a single local base's
        // constructor. Never cross an override or a conflicting field write.
        let mut parents = HashMap::new();
        if !calls.is_empty() {
            let classes = self
                .symbols
                .iter()
                .filter(|s| {
                    s.kind == "class"
                        && s.container_id.is_empty()
                        && self.frames[0]
                            .bindings
                            .get(s.name.as_str())
                            .is_some_and(|b| b.len() == 1)
                })
                .map(|s| (s.name.as_str(), s))
                .collect::<HashMap<_, _>>();
            let overrides = self
                .symbols
                .iter()
                .filter(|s| s.name == "__init__")
                .map(|s| s.container_id.as_str())
                .collect::<HashSet<_>>();
            for class in classes
                .values()
                .filter(|s| !overrides.contains(s.id.as_str()))
            {
                let Some((_, base)) = class.signature.split_once('(') else {
                    continue;
                };
                if let Some(parent) = classes.get(base.trim_end_matches(')').trim()) {
                    parents.insert(class.id.as_str(), parent.id.as_str());
                }
            }
        }
        let mut out = HashMap::<_, Vec<_>>::new();
        for (from, field, method, at) in calls {
            let mut owner = from.container_id.as_str();
            for _ in 0..32 {
                if types.contains_key(&(owner, field)) {
                    break;
                }
                let Some(parent) = parents.get(owner) else {
                    break;
                };
                owner = parent;
            }
            if let Some(Some(((typ, module), local))) = types.get(&(owner, field)) {
                if local.is_some_and(|(id, assigned_at)| id != &from.id || at < assigned_at) {
                    continue;
                }
                out.entry(from.id.clone()).or_default().push(AttributeCall {
                    typ: (*typ).to_owned(),
                    module: (*module).to_owned(),
                    field: field.to_owned(),
                    method: method.to_owned(),
                    same_method: local.is_some(),
                });
            }
        }
        out
    }

    fn collect(&mut self, root: Node) {
        let mut todo = vec![(root, 0)];
        while let Some((n, scope)) = todo.pop() {
            let owner = self.frames[scope].owner;
            let children = n.children();
            match n.ty() {
                b"function_definition" | b"lambda" => {
                    let Some(body) = n.field(b"body") else {
                        continue;
                    };
                    let mut header = scope;
                    let mut id = owner;
                    let mut method = None;
                    if let Some(name) = n.field(b"name") {
                        let name = self.text(name);
                        self.bind(scope, name, body.start(), Binding::Other);
                        let line = unsafe { ts_node_start_point(n).row } as usize + 1;
                        let Some(f) = self
                            .symbols
                            .iter()
                            .filter(|s| {
                                matches!(s.kind.as_str(), "function" | "method")
                                    && s.name == name
                                    && s.relation_start() <= line
                                    && line <= s.end_line
                            })
                            .min_by_key(|s| s.end_line - s.relation_start())
                        else {
                            continue;
                        };
                        id = &f.id;
                        header = self.child(scope, Kind::Header, id);
                        if f.kind == "method" {
                            method = n.field(b"parameters").map(|p| (f, p, header));
                        }
                    }
                    let child = self.child(self.parent(scope), Kind::Function, id);
                    self.frames[child].method = method;
                    self.targets(child, n.field(b"parameters"), 0, false);
                    // Only nested writes to a captured self can invalidate
                    // an enclosing method's receiver type.
                    self.frames[child].attribute_owner = if method.is_some() {
                        Some(child)
                    } else {
                        self.frames[scope].attribute_owner
                    };
                    todo.push((body, child));
                    for part in children
                        .into_iter()
                        .rev()
                        .filter(|c| c.start() != body.start())
                    {
                        todo.push((part, header))
                    }
                    continue;
                }
                b"class_definition" => {
                    let child = self.child(scope, Kind::Class, owner);
                    if let Some(name) = n.field(b"name") {
                        self.bind(scope, self.text(name), n.start(), Binding::Class);
                        self.frames[child].class_name = Some((self.text(name), n.start()));
                    }
                    todo.extend(children.into_iter().rev().map(|n| (n, child)));
                    continue;
                }
                b"list_comprehension"
                | b"set_comprehension"
                | b"dictionary_comprehension"
                | b"generator_expression" => {
                    let child = self.child(self.parent(scope), Kind::Comprehension, owner);
                    self.frames[child].attribute_owner = self.frames[scope].attribute_owner;
                    let mut first = true;
                    for part in children {
                        if part.ty() == b"for_in_clause" {
                            if let Some(iter) = part.field(b"right") {
                                todo.push((iter, if first { scope } else { child }))
                            }
                            self.targets(child, part.field(b"left"), 0, false);
                            first = false;
                        } else {
                            todo.push((part, child))
                        }
                    }
                    continue;
                }
                b"call" => {
                    if self.frames[scope].method.is_some() {
                        self.frames[scope].attributes.push((n, scope));
                    }
                    if let Some(f) = n.field(b"function").filter(|f| f.ty() == b"identifier") {
                        self.calls.push((scope, self.text(f), f.start()));
                    } else if let Some(f) = n.field(b"function").filter(|f| f.ty() == b"attribute")
                    {
                        if let (Some(obj), Some(args)) = (
                            f.field(b"object").filter(|o| o.ty() == b"identifier"),
                            n.field(b"arguments"),
                        ) {
                            self.selectors
                                .push((scope, self.text(obj), obj.start(), args.start()));
                        }
                    }
                }
                b"assignment" | b"augmented_assignment" => {
                    let at = if n.field(b"type").is_some() && n.field(b"right").is_none() {
                        usize::MAX
                    } else {
                        n.end()
                    };
                    if n.ty() == b"assignment"
                        && at != usize::MAX
                        && self.frames[scope].method.is_some()
                        && n.field(b"left").and_then(|l| self.self_field(l)).is_some()
                    {
                        self.frames[scope].attributes.push((n, scope));
                    } else {
                        self.targets(scope, n.field(b"left"), at, false);
                    }
                }
                b"named_expression" => {
                    let mut ambient = scope;
                    while self.frames[ambient].kind == Kind::Comprehension {
                        ambient = self.frames[ambient].parent.unwrap()
                    }
                    self.targets(
                        ambient,
                        n.field(b"name").or_else(|| children.first().copied()),
                        n.end(),
                        false,
                    );
                }
                b"for_statement" => self.targets(
                    scope,
                    n.field(b"left"),
                    n.field(b"body").map_or(n.start(), Node::start),
                    false,
                ),
                b"with_item" | b"except_clause" | b"except_group_clause" => {
                    if let Some(alias) = children
                        .iter()
                        .find(|c| c.ty() == b"as_pattern")
                        .and_then(|c| c.field(b"alias"))
                    {
                        self.targets(scope, Some(alias), alias.start(), false)
                    }
                }
                b"delete_statement" => {
                    self.targets(scope, children.first().copied(), n.start(), false)
                }
                b"case_clause" => {
                    for &pat in children.iter().filter(|c| c.ty() == b"case_pattern") {
                        self.targets(scope, Some(pat), pat.end(), true)
                    }
                }
                b"import_statement" | b"import_from_statement" => self.imports(scope, n),
                b"global_statement" | b"nonlocal_statement" => {
                    for &part in &children {
                        let name = self.text(part);
                        if n.ty() == b"global_statement" {
                            self.frames[scope].globals.insert(name);
                        } else {
                            self.frames[scope].nonlocals.insert(name);
                        }
                    }
                }
                _ => {}
            }
            todo.extend(children.into_iter().rev().map(|child| (child, scope)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parameter_blocks_workspace_fallback_but_declaration_is_not_a_call() {
        let source =
            "def check(compare, arg):\n    def nested(arg): pass\n    return compare(arg)\n";
        let symbol = Symbol {
            id: "check".into(),
            name: "check".into(),
            kind: "function".into(),
            start_line: 1,
            end_line: 3,
            ..Default::default()
        };
        let scopes = Scopes::new(source, std::slice::from_ref(&symbol));
        assert!(!scopes.generic_allowed(Some(&symbol), "compare"));
        assert!(scopes.generic_allowed(Some(&symbol), "nested"));
    }
    fn target(body: &str) -> Option<String> {
        let source = format!("from helper import compute as call\ndef f():\n    {body}\n");
        let symbol = Symbol {
            id: "f".into(),
            kind: "function".into(),
            name: "f".into(),
            start_line: 2,
            end_line: source.lines().count(),
            ..Default::default()
        };
        let scopes = Scopes::new(&source, std::slice::from_ref(&symbol));
        scopes
            .targets(Some(&symbol), "call")
            .first()
            .map(|(target, _)| target.to_owned())
    }
    #[test]
    fn lexical_bindings_and_comprehension_order() {
        for body in [
            "return call()",
            "return (lambda call=call(): call)()",
            "return [v for call in call()]",
        ] {
            assert_eq!(target(body).as_deref(), Some("compute"), "{body}");
        }
        for body in [
            "call = call()",
            "call: int\n    return call()",
            "return [call() for call in values]",
            "return (lambda call: call())(1)",
            "with ctx() as (call, other):\n        return call()",
            "match value:\n        case call:\n            return call()",
        ] {
            assert_eq!(target(body), None, "{body}");
        }
    }
}
