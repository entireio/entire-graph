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

pub(crate) enum Annotation {
    Imported { member: String, module: String },
    Local(usize),
    Blocked,
}

#[derive(Default)]
pub(crate) struct Scopes {
    pub(crate) malformed: bool,
    pub(crate) attribute_calls: HashMap<String, Vec<AttributeCall>>,
    calls: HashMap<String, HashMap<String, Vec<(String, String)>>>,
    generic: HashMap<String, HashMap<String, bool>>,
}

// Do not let tree-sitter nodes escape the lifetime of the parsed tree.
fn walk<'a, T: Default>(
    source: &'a str,
    symbols: &'a [Symbol],
    finish: impl FnOnce(Walker<'a>) -> T,
) -> Option<T> {
    let mut parser = Parser::new(unsafe { tree_sitter_python() });
    let Some(tree) = parser.parse(source.as_bytes()) else {
        return Some(T::default());
    };
    let tree = super::reparse::recover(
        &mut parser,
        tree,
        source.as_bytes(),
        super::Language::Python,
    );
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let mut walker = Walker {
        source,
        symbols,
        frames: vec![Frame::default()],
        calls: Vec::new(),
    };
    walker.collect(root);
    Some(finish(walker))
}

// Base expressions are evaluated before entering the class body. Keep
// just the binding for each queried header during hierarchy construction.
pub(crate) fn base_bindings<'a, 'b>(
    source: &'a str,
    symbols: &'a [Symbol],
    queries: impl Iterator<Item = (usize, &'b str)>,
) -> Vec<Option<Binding<'a>>> {
    walk(source, symbols, |walker| {
        let classes: HashMap<_, _> = walker
            .frames
            .iter()
            .filter_map(|frame| Some((frame.class_line, (frame.parent?, frame.class_name?))))
            .collect();
        queries
            .map(|(line, name)| {
                let &(parent, class) = classes.get(&line)?;
                Some(
                    walker
                        .binding(parent, name, class.1, Some(class))
                        .0
                        .unwrap_or(Binding::Other),
                )
            })
            .collect()
    })
    .unwrap_or_default()
}

// A function or method annotation uses the enclosing scope at the
// definition, before parameters or body imports can rebind the name.
// Signature resolution needs neither call targets nor receiver analysis.
pub(crate) fn annotations(
    source: &str,
    symbols: &[Symbol],
    imported: impl Fn(&str) -> bool,
) -> HashMap<String, HashMap<String, Annotation>> {
    walk(source, symbols, |walker| {
        let mut out = HashMap::<String, HashMap<String, Annotation>>::new();
        let classes: HashMap<_, _> = walker
            .frames
            .iter()
            .filter(|f| f.class_name.is_some())
            .map(|f| (f.class_line, f))
            .collect();
        for (from, definition, header) in walker.frames.iter().filter_map(|f| f.definition) {
            let params = definition
                .field(b"parameters")
                .into_iter()
                .flat_map(Node::children)
                .filter_map(|param| param.field(b"type"));
            let mut types: Vec<_> = params.chain(definition.field(b"return_type")).collect();
            while let Some(ty) = types.pop() {
                match ty.ty() {
                    b"identifier" | b"attribute" => {}
                    _ => {
                        types.extend(ty.children());
                        continue;
                    }
                }
                let spelling = walker.text(ty).split_whitespace().collect::<String>();
                let root = spelling.split('.').next().unwrap();
                let (visible, generic) = walker.binding(header, root, ty.start(), None);
                // Only genuinely unknown roots may fall back to a leaf.
                // A later assignment reserves the name throughout a function.
                if !imported(root) && (!spelling.contains('.') || (visible.is_none() && generic)) {
                    continue;
                }
                let annotation = match (visible, spelling.rsplit_once('.')) {
                    (Some(Binding::Import((member, module))), None) => Annotation::Imported {
                        member: member.to_owned(),
                        module: module.to_owned(),
                    },
                    (Some(Binding::Module(module)), Some((prefix, member))) => {
                        Annotation::Imported {
                            member: member.to_owned(),
                            module: format!("{module}{}", &prefix[root.len()..]),
                        }
                    }
                    (Some(Binding::Import((name, module))), Some((prefix, member))) => {
                        let sep = if module.ends_with('.') { "" } else { "." };
                        Annotation::Imported {
                            member: member.to_owned(),
                            module: format!("{module}{sep}{name}{}", &prefix[root.len()..]),
                        }
                    }
                    // Follow only members of the visible class. A sibling
                    // scope may import an unrelated module under this name.
                    (Some(Binding::Class(line)), _) => spelling
                        .split('.')
                        .skip(1)
                        .try_fold(line, |owner, name| {
                            match classes.get(&owner)?.bindings.get(name)?.last()?.1 {
                                Binding::Class(line) => Some(line),
                                _ => None,
                            }
                        })
                        .map_or(Annotation::Blocked, Annotation::Local),
                    _ => Annotation::Blocked,
                };
                out.entry(from.id.clone())
                    .or_default()
                    .insert(spelling, annotation);
            }
        }
        out
    })
    .unwrap_or_default()
}

impl Scopes {
    pub(crate) fn new(source: &str, symbols: &[Symbol]) -> Self {
        walk(source, symbols, Self::from_walker).unwrap_or_else(|| Self {
            malformed: true,
            ..Self::default()
        })
    }

    fn from_walker(walker: Walker<'_>) -> Self {
        let mut state = Self {
            attribute_calls: walker.attribute_calls(),
            ..Self::default()
        };
        for (frame, name, pos) in &walker.calls {
            let (binding, generic) = walker.lookup(*frame, name, *pos);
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
pub(crate) enum Binding<'a> {
    Class(usize),
    Module(&'a str),
    Import(Imported<'a>),
    Other,
}

#[derive(Default)]
struct Frame<'a> {
    definition: Option<(&'a Symbol, Node, usize)>,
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
    class_line: usize,
}

impl<'a> Frame<'a> {
    fn method(&self) -> Option<(&'a Symbol, Node, usize)> {
        self.definition.filter(|(s, _, _)| s.kind == "method")
    }
}

struct Walker<'a> {
    source: &'a str,
    symbols: &'a [Symbol],
    frames: Vec<Frame<'a>>,
    calls: Vec<(usize, &'a str, usize)>,
}

impl<'a> Walker<'a> {
    fn text(&self, n: Node) -> &'a str {
        &self.source[n.start()..n.end()]
    }
    fn lookup(&self, i: usize, name: &str, pos: usize) -> (Option<Imported<'a>>, bool) {
        let (binding, generic) = self.binding(i, name, pos, None);
        match binding {
            Some(Binding::Import(member)) => (Some(member), generic),
            _ => (None, generic),
        }
    }
    fn binding(
        &self,
        mut i: usize,
        name: &str,
        pos: usize,
        mut hidden: Option<(&'a str, usize)>,
    ) -> (Option<Binding<'a>>, bool) {
        let header = hidden.is_some() || self.frames[i].kind == Kind::Header;
        loop {
            let frame = &self.frames[i];
            if let Some(bindings) = frame.bindings.get(name) {
                for &(at, binding) in bindings.iter().rev() {
                    if at <= pos && hidden != Some((name, at)) {
                        // A visible local class is a constructor target even inside a
                        // closure. A later assignment or parameter hides it again.
                        let generic = match binding {
                            Binding::Class(_) => true,
                            Binding::Import(member) => member.0 == name,
                            Binding::Module(_) | Binding::Other => frame.owner.is_empty(),
                        };
                        return (Some(binding), generic);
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
                // A header sees its immediate enclosing class, but
                // that class cannot capture another class's namespace.
                if header && frame.kind == Kind::Class {
                    self.parent(parent)
                } else {
                    parent
                }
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
            let Some((from, definition, header)) = frame.method() else {
                continue;
            };
            let Some(params) = definition.field(b"parameters") else {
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
                let (imported, generic) = self.lookup(scope, name, node.start());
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
                            types.insert((&from.container_id, field), None);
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
                    .entry((&from.container_id, field))
                    .and_modify(|t| *t = None)
                    .or_insert(typ.map(|binding| (binding, local)));
            }
        }
        let mut out = HashMap::<_, Vec<_>>::new();
        for (from, field, method, at) in calls {
            if let Some(Some(((typ, module), local))) = types.get(&(&from.container_id, field)) {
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
                    let mut definition = None;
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
                        definition = Some((f, n, header));
                    }
                    let child = self.child(self.parent(scope), Kind::Function, id);
                    self.frames[child].definition = definition;
                    self.targets(child, n.field(b"parameters"), 0, false);
                    // Only nested writes to a captured self can invalidate
                    // an enclosing method's receiver type.
                    self.frames[child].attribute_owner = if self.frames[child].method().is_some() {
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
                        let line = unsafe { ts_node_start_point(n).row } as usize + 1;
                        self.bind(scope, self.text(name), n.start(), Binding::Class(line));
                        self.frames[child].class_line = line;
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
                    if self.frames[scope].method().is_some() {
                        self.frames[scope].attributes.push((n, scope));
                    }
                    if let Some(f) = n.field(b"function").filter(|f| f.ty() == b"identifier") {
                        self.calls.push((scope, self.text(f), f.start()));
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
                        && self.frames[scope].method().is_some()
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
