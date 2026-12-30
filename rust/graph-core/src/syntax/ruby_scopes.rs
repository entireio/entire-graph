//! Ruby facts for `self.class.<name>`, `super` and `@variable.<name>` calls,
//! read from the syntax tree: what each class and module declares, mixes in and calls, keyed by its lexical
//! path, or by the constant a call outside its body names. Offsets are node
//! starts, matching the symbols' source start bytes.
use super::*;
use crate::HashSet;
use std::rc::Rc;

/// Methods Ruby runs when a module is mixed in, a class is subclassed or a
/// method is added, and lookup fallbacks. A class or module that defines
/// one may change class methods, so it binds nothing.
pub(crate) const HOOKS: &[&str] = &[
    "included",
    "extended",
    "prepended",
    "inherited",
    "append_features",
    "prepend_features",
    "extend_object",
    "method_added",
    "singleton_method_added",
    "method_missing",
    "respond_to_missing?",
    "const_missing",
    "included_modules",
];

// Calls that may define, replace or hide any method of their receiver.
const META: &[&[u8]] = &[
    b"define_method",
    b"define_singleton_method",
    b"remove_method",
    b"undef_method",
    b"private_class_method",
    b"public_class_method",
    b"class_eval",
    b"class_exec",
    b"module_eval",
    b"module_exec",
    b"instance_eval",
    b"instance_exec",
    b"delegate",
    b"def_delegator",
    b"def_delegators",
    b"class_methods",
    b"included",
    b"extended",
    b"prepended",
];

// Calls that define or alias the methods their literal arguments name.
const NAMING: &[&[u8]] = &[
    b"alias_method",
    b"attr",
    b"attr_reader",
    b"attr_writer",
    b"attr_accessor",
    b"cattr_reader",
    b"cattr_writer",
    b"cattr_accessor",
    b"mattr_reader",
    b"mattr_writer",
    b"mattr_accessor",
    b"class_attribute",
];

/// A lexical path longer than this many bytes, or of more segments or
/// enclosing declarations, is unplaced, so no path or nesting a file stores
/// outgrows them.
const PATH_BYTES: usize = 1024;
const DEPTH: usize = 64;

/// The most nodes `tainted` reads of one value, and of one file.
const TAINT_NODES: usize = 4096;
const TAINT_BUDGET: usize = 1 << 20;

/// The lexical paths of the enclosing declarations, innermost first and
/// without the top level. Each declaration adds one link to the list of
/// the one around it, and every fact and constant inside shares it, so no
/// path or list is copied per item.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Nesting(Option<Rc<Link>>);

#[derive(Debug, PartialEq)]
struct Link {
    path: Rc<str>,
    depth: usize,
    outer: Nesting,
}

impl Nesting {
    fn within(&self, path: Rc<str>) -> Self {
        Self(Some(Rc::new(Link {
            path,
            depth: self.depth() + 1,
            outer: self.clone(),
        })))
    }

    fn depth(&self) -> usize {
        self.0.as_ref().map_or(0, |link| link.depth)
    }

    pub(crate) fn first(&self) -> Option<&str> {
        self.0.as_ref().map(|link| &*link.path)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &str> {
        std::iter::successors(self.0.as_deref(), |link| link.outer.0.as_deref())
            .map(|link| &*link.path)
    }
}

/// A constant as written, with the lexical paths it is looked up in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Written {
    pub(crate) nesting: Nesting,
    pub(crate) spelling: String,
}

/// The class or module a fact is about.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Owner {
    /// Declared at this lexical path, from inside its body.
    Path(Rc<str>),
    /// Named by a constant outside its body, as in `Client.extend Limits`.
    Constant(Written),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Fact {
    /// A class declaration and its superclass: `None` when none is
    /// written, `Some(None)` when it is not a constant.
    Class(Option<Option<Written>>),
    Module,
    /// `include`, `extend` or `prepend`, in the body, in `class << self` or
    /// from outside; `None` for an argument that is not a constant.
    Mixin(Option<Written>),
    /// An instance method.
    Method(String),
    /// A singleton method, with its start byte when written `def self.x`
    /// in the class body or `def x` directly in its `class << self`.
    Singleton(String, Option<usize>),
    /// A call that may change any method, or the singleton class.
    Meta,
    /// A call that defines or aliases this method, such as `alias` or
    /// `class_attribute :limit`.
    Named(String),
    /// A call on the class in its body or `class << self`, without a
    /// receiver or on `self`, such as `has_many` or `private`.
    Macro(String),
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Facts {
    /// Facts with their owner, shared by every fact about it.
    pub(crate) facts: Vec<(Rc<Owner>, Fact)>,
    /// Lexical paths of classes, modules and assigned constants, with
    /// their prefixes.
    pub(crate) namespaces: Vec<String>,
    /// Names of classes and modules the tree cannot place: declared with a
    /// compact name inside another declaration, or at a path too long to
    /// keep.
    pub(crate) unplaced: Vec<String>,
    /// (instance method start, class path, name) of each `self.class.<name>`
    /// call in an instance method declared directly in a class body.
    pub(crate) calls: Vec<(usize, Rc<str>, String)>,
    /// (start, class or module path, name) of each instance method declared
    /// directly in a class or module body.
    pub(crate) instances: Vec<(usize, Rc<str>, String)>,
    /// (instance method start, class path) of each method that calls
    /// `super`, declared directly in a class body.
    pub(crate) supers: Vec<(usize, Rc<str>)>,
    /// Each write of an instance variable in an instance method, with the
    /// constant when the value is `Constant.new(...)`. Writes of `nil` are
    /// left out: a call on it runs no method.
    pub(crate) writes: Vec<(Rc<str>, String, Option<Written>)>,
    /// (instance method start, class path, variable, name) of each
    /// `@variable.<name>` call, under the same rule as `calls`.
    pub(crate) variable_calls: Vec<(usize, Rc<str>, String, String)>,
}

/// The variable name of a write that may reach any instance variable.
pub(crate) const ANY_VARIABLE: &str = "@";

#[derive(Clone, Copy, PartialEq)]
enum Role {
    /// Directly in a class or module body.
    Body,
    /// In a block of a class or module body, where `self` is usually
    /// still the class.
    Block,
    /// In `class << self`, `true` directly in the class body, or in
    /// `class << Name`.
    Singleton(bool),
    /// In a singleton method, where `self` is the class.
    Class,
    /// In an instance method, with its start when declared directly in a
    /// class body.
    Instance(Option<usize>),
    /// Where `self` is no known class or module.
    Other,
}

#[derive(Clone)]
struct At {
    owner: Option<Rc<Owner>>,
    /// The owner is a class declared here, not a module.
    class: bool,
    role: Role,
    /// Unknown inside a declaration whose path is unknown.
    nest: Option<Nesting>,
    /// The node is the target of an assignment, which calls the setter.
    assigned: bool,
    /// The node is a bare name that may call a method: not a method name
    /// of a call or definition, a parameter or an alias operand.
    bare: bool,
    /// Parameters of the enclosing blocks and lambdas in this body, which
    /// a bare name reads instead of calling a method.
    locals: Locals,
    /// A `self` here hands the class to no other code: the receiver of a
    /// call or an operator, the value of `class << x`, the object of
    /// `def x.name`, the scope of `x::NAME`, the value a method returns as
    /// its last statement, or one in parentheses there.
    kept: bool,
}

/// Parameter names of the enclosing blocks and lambdas, innermost first,
/// each block's own set shared by everything inside it. Past `DEPTH`
/// blocks no more are kept, so a name there counts as a call.
#[derive(Clone, Default)]
struct Locals(Option<Rc<Frame>>);

struct Frame {
    names: HashSet<String>,
    depth: usize,
    outer: Locals,
}

impl Locals {
    fn contains(&self, name: &[u8]) -> bool {
        let name = String::from_utf8_lossy(name);
        std::iter::successors(self.0.as_deref(), |f| f.outer.0.as_deref())
            .any(|f| f.names.contains(name.as_ref()))
    }
}

// The names a block's or lambda's parameter list declares, in a frame
// inside `outer`.
fn with_parameters(node: Node, src: &[u8], outer: &Locals) -> Locals {
    let depth = outer.0.as_ref().map_or(0, |f| f.depth);
    let Some(params) = node.field(b"parameters").filter(|_| depth < DEPTH) else {
        return outer.clone();
    };
    let mut names = HashSet::new();
    // `|(a, (b, c))|` nests its names.
    let mut todo = params.children();
    while let Some(p) = todo.pop() {
        if p.ty() == b"destructured_parameter" {
            todo.extend(p.children());
            continue;
        }
        let name = if p.ty() == b"identifier" {
            Some(p)
        } else {
            p.field(b"name").filter(|n| n.ty() == b"identifier")
        };
        names.extend(name.map(|n| text(n, src)));
    }
    Locals(Some(Rc::new(Frame {
        names,
        depth: depth + 1,
        outer: outer.clone(),
    })))
}

// Whether `child`, a name in `parent`, is one that calls no method.
fn names_no_call(parent: Node, child: Node) -> bool {
    let is = |field: &[u8]| {
        parent
            .field(field)
            .is_some_and(|f| f.start() == child.start() && f.end() == child.end())
    };
    let ty = parent.ty();
    ty.ends_with(b"parameter")
        || ty.ends_with(b"parameters")
        || matches!(ty, b"alias" | b"undef" | b"exception_variable")
        || (matches!(ty, b"call" | b"method" | b"singleton_method")
            && (is(b"method") || is(b"name")))
        || (ty == b"for" && is(b"pattern"))
}

fn text(node: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(node.text(src)).into_owned()
}

pub(crate) fn leaf(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

pub(crate) fn join(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_owned()
    } else {
        format!("{namespace}::{name}")
    }
}

// A receiver without the parentheses around it, at any depth: `((self))`
// is `self`. `None` for parentheses around other than one statement.
fn unwrapped(node: Node) -> Option<Node> {
    let mut node = node;
    while node.ty() == b"parenthesized_statements" {
        let mut inner = node.children().into_iter();
        let first = inner.next()?;
        if inner.next().is_some() {
            return None;
        }
        node = first;
    }
    Some(node)
}

// Whether a receiver is `self`, inside any parentheses. Every check for a
// `self` receiver goes through here.
fn is_self(node: Node) -> bool {
    unwrapped(node).is_some_and(|n| n.ty() == b"self")
}

// Whether a value may be the class, or hold it, in its body: anywhere
// inside it, `self` or an instance, class or global variable, as in
// `[@me].first`. Every other way the class reaches a value passes `self`
// on, which counts as metaprogramming by itself (see `receiver`), and a
// bare name there is a call on the class already. Text, symbols and
// numbers are values of their own and are not entered, so a constant list
// of any length is plain. Past `TAINT_NODES` nodes, or once the file's
// `budget` is spent, the value counts as one that may be the class.
fn tainted(node: Node, budget: &mut usize) -> bool {
    let mut todo = vec![node];
    let mut seen = 0;
    while let Some(n) = todo.pop() {
        seen += 1;
        if seen > TAINT_NODES || *budget == 0 {
            return true;
        }
        *budget -= 1;
        match n.ty() {
            b"self" | b"instance_variable" | b"class_variable" | b"global_variable" => return true,
            b"string" | b"string_array" | b"symbol_array" | b"simple_symbol"
            | b"delimited_symbol" | b"integer" | b"float" | b"rational" | b"complex"
            | b"character" | b"regex" | b"heredoc_body" | b"comment" => {}
            _ => todo.extend(n.children()),
        }
    }
    false
}

// A constant path as written, `Api::Client` or `::Client`, when every
// segment is a constant. Walked in a loop, so a path of any length cannot
// exhaust the stack.
fn spelled(node: Node, src: &[u8]) -> Option<String> {
    let mut part = Some(node);
    while let Some(n) = part {
        part = match n.ty() {
            b"constant" => None,
            b"scope_resolution" if n.field(b"name").is_some_and(|m| m.ty() == b"constant") => {
                n.field(b"scope")
            }
            _ => return None,
        };
    }
    Some(text(node, src))
}

// The constant a node names, where it is written: `Err` with its name alone
// inside a declaration whose path is unknown.
fn written(node: Node, src: &[u8], nest: Option<&Nesting>) -> Option<Result<Written, String>> {
    let spelling = spelled(unwrapped(node)?, src)?;
    Some(match nest {
        Some(nest) => Ok(Written {
            nesting: nest.clone(),
            spelling,
        }),
        None => Err(leaf(&spelling).to_owned()),
    })
}

// A literal method name: `:limit`, `:"limit"` or `"limit"`.
fn literal_name(node: Node, src: &[u8]) -> Option<String> {
    match node.ty() {
        b"simple_symbol" => Some(text(node, src).trim_start_matches(':').to_owned()),
        b"string" | b"delimited_symbol" => {
            let parts = node.children();
            if parts.iter().any(|p| p.ty() != b"string_content") {
                return None;
            }
            Some(parts.iter().map(|p| text(*p, src)).collect())
        }
        _ => None,
    }
}

fn arguments(call: Node) -> Vec<Node> {
    call.field(b"arguments")
        .map_or_else(Vec::new, |a| a.children())
}

// What a call with these arguments does to its receiver, by the tables.
// `send(:name, ...)` counts as the call it names; with a name that is not
// literal it may do anything. A chain of them is unwrapped in a loop.
fn classify(method: &[u8], args: &[Node], src: &[u8], nest: Option<&Nesting>) -> Vec<Fact> {
    let (mut name, mut args) = (method.to_vec(), args);
    while matches!(&name[..], b"send" | b"public_send" | b"__send__") {
        let Some(sent) = args.first().and_then(|a| literal_name(*a, src)) else {
            return vec![Fact::Meta];
        };
        (name, args) = (sent.into_bytes(), &args[1..]);
    }
    let method = &name[..];
    if META.contains(&method) {
        return vec![Fact::Meta];
    }
    if matches!(method, b"include" | b"extend" | b"prepend") {
        return args
            .iter()
            .map(|a| Fact::Mixin(written(*a, src, nest).and_then(Result::ok)))
            .collect();
    }
    if NAMING.contains(&method) {
        return args
            .iter()
            .filter(|a| !matches!(a.ty(), b"pair" | b"hash"))
            .map(|a| literal_name(*a, src).map_or(Fact::Meta, Fact::Named))
            .collect();
    }
    Vec::new()
}

// Where `self` is the class or module while its body runs.
fn on_class(role: Role) -> bool {
    matches!(role, Role::Body | Role::Block | Role::Singleton(_))
}

// `self.class` exactly, without arguments or a block, inside any
// parentheses: `(self.class)` and `(self).class` too. Every check for a
// `self.class` receiver goes through here.
fn is_self_class(node: Node, src: &[u8]) -> bool {
    unwrapped(node).is_some_and(|node| {
        node.ty() == b"call"
            && node.field(b"receiver").is_some_and(is_self)
            && node
                .field(b"method")
                .is_some_and(|m| m.text(src) == b"class")
            && node.field(b"arguments").is_none()
            && node.field(b"block").is_none()
    })
}

// The name in `self.class.<name>`.
fn class_call_name(call: Node, src: &[u8]) -> Option<String> {
    let method = call.field(b"method").filter(|m| m.ty() == b"identifier")?;
    call.field(b"receiver")
        .is_some_and(|r| is_self_class(r, src))
        .then(|| text(method, src))
}

// `Constant.new(...)`, as the constant.
fn constructed(node: Node, src: &[u8], nest: Option<&Nesting>) -> Option<Written> {
    let node = unwrapped(node).filter(|n| n.ty() == b"call")?;
    node.field(b"method").filter(|m| m.text(src) == b"new")?;
    written(node.field(b"receiver")?, src, nest)?.ok()
}

// The instance variables the target of an assignment writes.
fn variables(target: Node, src: &[u8]) -> Vec<String> {
    let mut todo = vec![target];
    let mut out = Vec::new();
    while let Some(n) = todo.pop() {
        match n.ty() {
            b"instance_variable" => out.push(text(n, src)),
            b"left_assignment_list"
            | b"destructured_left_assignment"
            | b"rest_assignment"
            | b"exception_variable" => todo.extend(n.children()),
            _ => {}
        }
    }
    out
}

// Blocks evaluated with another `self`: the receiver, or a new class.
fn rebinds_self(call: Node, src: &[u8]) -> bool {
    let method = call.field(b"method").map_or(&b""[..], |m| m.text(src));
    let receiver = call.field(b"receiver").and_then(unwrapped).map(|r| {
        let name = r.field(b"name").filter(|_| r.field(b"scope").is_none());
        name.unwrap_or(r).text(src)
    });
    matches!(
        method,
        b"instance_eval"
            | b"instance_exec"
            | b"class_eval"
            | b"class_exec"
            | b"module_eval"
            | b"module_exec"
    ) || matches!(
        (method, receiver),
        (b"new", Some(b"Class" | b"Module" | b"Struct")) | (b"define", Some(b"Data"))
    )
}

/// The facts of a file read in full: `None` for one that does not parse
/// cleanly, so no edge depends on a recovered tree, or that is not UTF-8,
/// whose decoded offsets differ from the symbols' byte offsets. `Err` when
/// the parse does not finish within `budget`.
pub(crate) fn facts(
    file: &File,
    budget: Option<&(u64, String)>,
) -> Result<Option<Facts>, Diagnostic> {
    let std::borrow::Cow::Borrowed(source) = String::from_utf8_lossy(&file.content) else {
        return Ok(None);
    };
    let src = source.as_bytes();
    let mut out = Facts::default();
    let tree = receiver_tree(file, source, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return Ok(None);
    }
    // Declared paths with all their prefixes, and assigned constants.
    let mut declared: HashSet<String> = HashSet::new();
    let mut assigned: HashSet<String> = HashSet::new();
    // Top-level code runs on `Object`: a `def` or `include` there gives
    // every class a method or an ancestor.
    let top = At {
        owner: Some(Rc::new(Owner::Path("Object".into()))),
        class: false,
        role: Role::Body,
        nest: Some(Nesting::default()),
        assigned: false,
        bare: false,
        locals: Locals::default(),
        kept: false,
    };
    let mut stack = vec![(root, top)];
    let mut budget = TAINT_BUDGET;
    while let Some((n, at)) = stack.pop() {
        let mut inner = At {
            assigned: false,
            ..at.clone()
        };
        let mut rebound = None;
        let add = |out: &mut Facts, fact: Fact| {
            if let Some(owner) = &at.owner {
                out.facts.push((owner.clone(), fact));
            }
        };
        // Only a declaration's body, a plain assignment, a call without
        // `&.` and its arguments keep a definition plain: one inside a
        // conditional, a loop, `begin` or `||=` may not run, or may run
        // after a later one.
        let opaque = !match n.ty() {
            b"call" => n.field(b"operator").map_or(true, |o| o.text(src) != b"&."),
            ty => matches!(
                ty,
                b"program"
                    | b"class"
                    | b"module"
                    | b"singleton_class"
                    | b"body_statement"
                    | b"assignment"
                    | b"argument_list"
            ),
        };
        let demoted = |role| match role {
            Role::Body if opaque => Role::Block,
            Role::Singleton(true) if opaque => Role::Singleton(false),
            role => role,
        };
        let self_is_class = matches!(
            at.role,
            Role::Body | Role::Block | Role::Singleton(_) | Role::Class
        );
        // Top-level code outside a method runs on the main object, which no
        // class's methods depend on.
        let main = on_class(at.role) && at.nest.as_ref().is_some_and(|n| n.first().is_none());
        // A receiver other than `self`, `self.class` or a constant may be
        // `self` under another name: a local assigned from it, `itself`,
        // `then`, a `send` of a name not written. A change through it counts
        // as metaprogramming on the class or module whose code makes it.
        let unknown = !main && (self_is_class || matches!(at.role, Role::Instance(_)));
        let write = |out: &mut Facts, target: Node, value: Option<Node>| {
            // A block in a class body, as of `define_method`, can run on an
            // instance. Where `self` is something else, a constant or not
            // known, the variable is that of any class.
            let path: Rc<str> = match (at.role, at.owner.as_deref()) {
                (Role::Instance(_) | Role::Block, Some(Owner::Path(path))) => path.clone(),
                (Role::Instance(_) | Role::Block | Role::Other, _) => "".into(),
                _ => return,
            };
            let class = value
                .filter(|_| target.ty() == b"instance_variable")
                .and_then(|v| constructed(v, src, at.nest.as_ref()));
            for name in variables(target, src) {
                out.writes.push((path.clone(), name, class.clone()));
            }
        };
        match n.ty() {
            b"class" | b"module" => {
                let module = n.ty() == b"module";
                let name = n.field(b"name");
                let spelling = name.map_or_else(String::new, |name| text(name, src));
                let compact = name.is_some_and(|name| name.ty() == b"scope_resolution");
                let outer = at.nest.as_ref();
                // A compact name such as `class Api::Client` inside another
                // declaration may be nested or top level: unplaced.
                let path = match (spelling.strip_prefix("::"), outer.map(Nesting::first)) {
                    (Some(absolute), _) => Some(absolute.to_owned()),
                    (None, Some(None)) => Some(spelling.clone()),
                    (None, Some(Some(cref))) if !compact => Some(join(cref, &spelling)),
                    _ => None,
                };
                let Some(path) = path.filter(|p| {
                    p.matches("::").count() < DEPTH
                        && p.len() <= PATH_BYTES
                        && outer.map_or(0, Nesting::depth) < DEPTH
                }) else {
                    out.unplaced.push(leaf(&spelling).to_owned());
                    inner = At {
                        owner: None,
                        class: false,
                        role: Role::Other,
                        nest: None,
                        assigned: false,
                        bare: false,
                        locals: Locals::default(),
                        kept: false,
                    };
                    stack.extend(n.children().into_iter().rev().map(|c| (c, inner.clone())));
                    continue;
                };
                // Stored once each; the set holds every prefix of what it
                // holds, so the first known prefix ends the walk.
                let mut known = Some(path.as_str());
                while let Some(namespace) = known.filter(|n| !declared.contains(*n)) {
                    declared.insert(namespace.to_owned());
                    known = namespace.rsplit_once("::").map(|(parent, _)| parent);
                }
                let path: Rc<str> = path.into();
                let fact = if module {
                    Fact::Module
                } else {
                    Fact::Class(n.field(b"superclass").map(|s| {
                        s.children()
                            .into_iter()
                            .next()
                            .and_then(|s| written(s, src, at.nest.as_ref()))
                            .and_then(Result::ok)
                    }))
                };
                let owner = Rc::new(Owner::Path(path.clone()));
                out.facts.push((owner.clone(), fact));
                // A compact name opens only the declaration, not its scope.
                let nest = outer.map(|outer| outer.within(path));
                // A declaration that may not run keeps none of its
                // definitions plain.
                inner = At {
                    owner: Some(owner),
                    class: !module,
                    role: if at.role == Role::Body {
                        Role::Body
                    } else {
                        Role::Block
                    },
                    nest,
                    assigned: false,
                    bare: false,
                    locals: Locals::default(),
                    kept: false,
                };
            }
            b"singleton_class" => {
                let value = n.field(b"value");
                if value.is_some_and(is_self) && self_is_class {
                    inner.role = Role::Singleton(at.role == Role::Body);
                } else if value.is_some_and(is_self) && matches!(at.role, Role::Instance(_)) {
                    // `class << self` in an instance method changes the
                    // instance, such as its `class`.
                    add(&mut out, Fact::Meta);
                    inner.owner = None;
                    inner.role = Role::Other;
                } else {
                    inner.owner = None;
                    inner.role = Role::Other;
                    match value.and_then(|v| written(v, src, at.nest.as_ref())) {
                        // `class << Client` opens that class from outside.
                        Some(Ok(w)) => {
                            inner.owner = Some(Rc::new(Owner::Constant(w)));
                            inner.class = false;
                            inner.role = Role::Singleton(false);
                        }
                        Some(Err(name)) => out.unplaced.push(name),
                        // `class << object` may open the singleton class
                        // of `self`.
                        None if unknown => add(&mut out, Fact::Meta),
                        None => {}
                    }
                }
            }
            b"method" => {
                let name = n.field(b"name").map_or_else(String::new, |m| text(m, src));
                inner.role = match at.role {
                    Role::Body => {
                        if let Some(Owner::Path(path)) = at.owner.as_deref() {
                            out.instances.push((n.start(), path.clone(), name.clone()));
                        }
                        add(&mut out, Fact::Method(name));
                        Role::Instance(at.class.then_some(n.start()))
                    }
                    Role::Singleton(plain) => {
                        add(&mut out, Fact::Singleton(name, plain.then_some(n.start())));
                        Role::Class
                    }
                    Role::Block | Role::Class | Role::Instance(_) => {
                        add(&mut out, Fact::Method(name.clone()));
                        add(&mut out, Fact::Singleton(name, None));
                        Role::Instance(None)
                    }
                    Role::Other => Role::Other,
                };
            }
            b"singleton_method" => {
                let object = n.field(b"object");
                let name = n.field(b"name").map_or_else(String::new, |m| text(m, src));
                if object.is_some_and(is_self) && self_is_class {
                    let plain = (at.role == Role::Body).then_some(n.start());
                    add(&mut out, Fact::Singleton(name, plain));
                    inner.role = Role::Class;
                } else if object.is_some_and(is_self) && matches!(at.role, Role::Instance(_)) {
                    // `def self.class` in an instance method changes the
                    // instance, or whatever extends the module.
                    add(&mut out, Fact::Meta);
                    inner.owner = None;
                    inner.role = Role::Other;
                } else {
                    inner.owner = None;
                    inner.role = Role::Other;
                    // `def Client.limit` replaces that class method.
                    match object.and_then(|o| written(o, src, at.nest.as_ref())) {
                        Some(Ok(w)) => {
                            let owner = Rc::new(Owner::Constant(w));
                            out.facts.push((owner.clone(), Fact::Singleton(name, None)));
                            inner.owner = Some(owner);
                            inner.class = false;
                            inner.role = Role::Class;
                        }
                        Some(Err(name)) => out.unplaced.push(name),
                        // `def object.limit` may define it on `self`.
                        None if unknown => add(&mut out, Fact::Meta),
                        None => {}
                    }
                }
            }
            // Where `self` is the class, `self` anywhere but as a receiver
            // hands the class to other code, as `Registry.register(self)`,
            // `ME = self` or `[self].each { |k| }` do, which may change it.
            b"self" if self_is_class && !main && !at.kept => add(&mut out, Fact::Meta),
            b"lambda" => inner.locals = with_parameters(n, src, &at.locals),
            b"block" | b"do_block" => {
                inner.locals = with_parameters(n, src, &at.locals);
                inner.role = match at.role {
                    Role::Body | Role::Block => Role::Block,
                    Role::Singleton(_) => Role::Singleton(false),
                    role => role,
                }
            }
            b"alias" => {
                for field in [&b"name"[..], b"alias"] {
                    if let Some(name) = n.field(field) {
                        let name = literal_name(name, src).unwrap_or_else(|| text(name, src));
                        add(&mut out, Fact::Named(name));
                    }
                }
            }
            b"undef" => add(&mut out, Fact::Meta),
            b"super" => {
                if let (Role::Instance(Some(start)), Some(Owner::Path(path))) =
                    (at.role, at.owner.as_deref())
                {
                    out.supers.push((start, path.clone()));
                }
            }
            b"exception_variable" => write(&mut out, n, None),
            b"for" => {
                if let Some(pattern) = n.field(b"pattern") {
                    write(&mut out, pattern, None);
                }
            }
            // A bare name in a body, unless assigned, calls the method of
            // that name on the class, as `install()` does; a local variable
            // read so counts as a call too.
            b"identifier"
                if at.bare
                    && !at.assigned
                    && on_class(at.role)
                    && !at.locals.contains(n.text(src)) =>
            {
                add(&mut out, Fact::Macro(text(n, src)));
                // A bare `private` in `class << self` hides the class
                // methods after it.
                if matches!(at.role, Role::Singleton(_))
                    && matches!(n.text(src), b"private" | b"protected")
                {
                    add(&mut out, Fact::Meta)
                }
            }
            b"assignment" | b"operator_assignment" => {
                // `Base = Class.new` inside `module Web` is the constant
                // `Web::Base`, which lexical lookup finds first.
                let left = n.field(b"left");
                if let (Some(left), Some(nest)) = (left, &at.nest) {
                    if matches!(left.ty(), b"constant" | b"scope_resolution") {
                        let name = text(left, src);
                        let path = match name.strip_prefix("::") {
                            Some(absolute) => absolute.to_owned(),
                            None => join(nest.first().unwrap_or(""), &name),
                        };
                        // Unplaced when too long to keep, so lookup never
                        // misses it.
                        if path.len() > PATH_BYTES {
                            out.unplaced.push(leaf(&name).to_owned());
                        } else {
                            assigned.insert(path);
                        }
                    }
                }
                if let Some(left) = left {
                    let value = n.field(b"right");
                    if value.is_none_or(|v| v.ty() != b"nil") {
                        write(&mut out, left, value);
                    }
                    for child in n.children().into_iter().rev() {
                        let target = child.start() == left.start() && child.end() == left.end();
                        stack.push((
                            child,
                            At {
                                assigned: target,
                                bare: false,
                                kept: false,
                                role: demoted(at.role),
                                ..at.clone()
                            },
                        ));
                    }
                    continue;
                }
            }
            b"call" => {
                let method = n.field(b"method").map_or(&b""[..], |m| m.text(src));
                let receiver = n.field(b"receiver");
                // The class or module whose methods a call on this receiver
                // may change.
                // In an instance method `self` is an instance, or for a
                // module whatever extends it, which may be a class: a call
                // there that may change it, such as defining `class` on
                // it, counts as one on the class or module.
                let on_self = self_is_class || matches!(at.role, Role::Instance(_));
                let own = || on_self.then(|| at.owner.clone()).flatten().map(Ok);
                // With whether the receiver is known; on another, see
                // `unknown`.
                let subject = |receiver: Option<Node>| match receiver {
                    None => (own(), true),
                    Some(r) if is_self(r) => (own(), true),
                    Some(r)
                        if is_self_class(r, src)
                            && at.class
                            && matches!(at.role, Role::Instance(_)) =>
                    {
                        (at.owner.clone().map(Ok), true)
                    }
                    Some(r) => match written(r, src, at.nest.as_ref()) {
                        Some(w) => (Some(w.map(|w| Rc::new(Owner::Constant(w)))), true),
                        None => (unknown.then(|| at.owner.clone()).flatten().map(Ok), false),
                    },
                };
                // Any call on the singleton class.
                let singleton = match receiver.map(unwrapped) {
                    Some(Some(r))
                        if r.ty() == b"identifier" && r.text(src) == b"singleton_class" =>
                    {
                        Some(subject(None))
                    }
                    Some(Some(r))
                        if r.ty() == b"call"
                            && r.field(b"method")
                                .is_some_and(|m| m.text(src) == b"singleton_class") =>
                    {
                        Some(subject(r.field(b"receiver")))
                    }
                    _ => None,
                };
                let ((target, known), mut facts) = match singleton {
                    Some(target) => (target, vec![Fact::Meta]),
                    None => (
                        subject(receiver),
                        classify(method, &arguments(n), src, at.nest.as_ref()),
                    ),
                };
                if !known && !facts.is_empty() {
                    facts = vec![Fact::Meta];
                }
                // In the body, any other call on what may be the class, such
                // as `[@me].first.has_many :x`, counts as a call on it, and so
                // does one on the constant that names it, `C.has_many :x` in
                // `class C`. Calls on other constants, as `Client.new` in a
                // spec, change nothing.
                let body = on_class(at.role) && !main && facts.is_empty();
                let maybe = body
                    && !known
                    && receiver.is_some_and(|r| !is_self(r) && tainted(r, &mut budget));
                let named = body
                    && known
                    && matches!(
                        (target.as_ref(), at.owner.as_deref()),
                        (Some(Ok(o)), Some(Owner::Path(path)))
                            if matches!(&**o, Owner::Constant(w) if leaf(&w.spelling) == leaf(path))
                    );
                if maybe || named {
                    add(
                        &mut out,
                        Fact::Macro(String::from_utf8_lossy(method).into_owned()),
                    );
                }
                // `private` in `class << self`, bare or on `self`, hides
                // class methods.
                if receiver.map_or(true, is_self)
                    && facts.is_empty()
                    && matches!(at.role, Role::Singleton(_))
                    && matches!(method, b"private" | b"protected")
                {
                    facts.push(Fact::Meta)
                }
                // Every call on the class in its body, bare or on `self`,
                // is named too, whatever else it does.
                if receiver.map_or(true, is_self) && on_class(at.role) {
                    let name = String::from_utf8_lossy(method).into_owned();
                    facts.insert(0, Fact::Macro(name));
                }
                match target {
                    Some(Ok(owner)) => out
                        .facts
                        .extend(facts.into_iter().map(|f| (owner.clone(), f))),
                    Some(Err(name)) if !facts.is_empty() => out.unplaced.push(name),
                    _ => {}
                }
                if let (Role::Instance(Some(start)), false) = (at.role, at.assigned) {
                    if let (Some(name), Some(Owner::Path(path))) =
                        (class_call_name(n, src), at.owner.as_deref())
                    {
                        out.calls.push((start, path.clone(), name));
                    }
                    let variable = receiver.filter(|r| r.ty() == b"instance_variable");
                    let name = n.field(b"method").filter(|m| m.ty() == b"identifier");
                    if let (Some(variable), Some(name), Some(Owner::Path(path))) =
                        (variable, name, at.owner.as_deref())
                    {
                        let (variable, name) = (text(variable, src), text(name, src));
                        out.variable_calls
                            .push((start, path.clone(), variable, name));
                    }
                }
                // Writers and `instance_variable_set` reach a variable from
                // anywhere, and on another object that of any class.
                let own = at.owner.as_deref().and_then(|o| match o {
                    Owner::Path(path) => Some(path),
                    _ => None,
                });
                if matches!(method, b"attr_writer" | b"attr_accessor") {
                    for (path, arg) in own.into_iter().flat_map(|p| {
                        let named = arguments(n).into_iter();
                        named.map(move |arg| (p, arg))
                    }) {
                        let name = literal_name(arg, src).unwrap_or_default();
                        out.writes.push((path.clone(), format!("@{name}"), None));
                    }
                } else if method == b"instance_variable_set" {
                    let name = arguments(n).first().and_then(|a| literal_name(*a, src));
                    let foreign = !receiver.map_or(true, is_self);
                    match (name.filter(|_| foreign), own) {
                        (Some(name), _) => out.writes.push(("".into(), name, None)),
                        (None, Some(path)) => {
                            out.writes.push((path.clone(), ANY_VARIABLE.into(), None))
                        }
                        (None, None) => {}
                    }
                }
                if rebinds_self(n, src) {
                    rebound = n.field(b"block").map(|b| (b.start(), b.end()));
                }
            }
            _ => {}
        }
        // Every target of `a, self.class.x = ...` is assigned too.
        let targets = at.assigned
            && matches!(
                n.ty(),
                b"left_assignment_list" | b"destructured_left_assignment" | b"rest_assignment"
            );
        // Reversed, so the stack visits the tree in source order.
        let children = n.children();
        let single = children.len() == 1;
        let last = children
            .iter()
            .rev()
            .find(|c| c.ty() != b"comment")
            .map(|c| (c.start(), c.end()));
        for child in children.into_iter().rev() {
            let holds = |field: &[u8]| {
                n.field(field)
                    .is_some_and(|f| f.start() == child.start() && f.end() == child.end())
            };
            // The caller of a method already holds what it returns.
            let kept = match n.ty() {
                b"call" => holds(b"receiver"),
                b"singleton_class" => holds(b"value"),
                b"singleton_method" => holds(b"object") || holds(b"body"),
                b"method" => holds(b"body"),
                b"scope_resolution" => holds(b"scope"),
                // `self || x` and `self or x` are `self` itself.
                b"binary" => {
                    holds(b"left")
                        && n.field(b"operator")
                            .is_some_and(|o| !matches!(o.text(src), b"||" | b"or"))
                }
                b"unary" => holds(b"operand"),
                b"parenthesized_statements" => at.kept && single,
                b"body_statement" => at.kept && last == Some((child.start(), child.end())),
                _ => false,
            };
            let mut scope = At {
                assigned: targets,
                bare: child.ty() == b"identifier" && !names_no_call(n, child),
                kept,
                ..inner.clone()
            };
            scope.role = demoted(scope.role);
            if rebound == Some((child.start(), child.end())) {
                scope.owner = None;
                scope.role = Role::Other;
            }
            stack.push((child, scope));
        }
    }
    out.namespaces = declared.into_iter().chain(assigned).collect();
    out.namespaces.sort_unstable();
    out.namespaces.dedup();
    out.unplaced.sort_unstable();
    out.unplaced.dedup();
    out.calls.sort_unstable();
    out.calls.dedup();
    out.supers.sort_unstable();
    out.supers.dedup();
    out.variable_calls.sort_unstable();
    out.variable_calls.dedup();
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(src: &str) -> Facts {
        let file = File {
            path: "a.rb".into(),
            language: "Ruby".into(),
            content: src.into(),
            ..Default::default()
        };
        facts(&file, None).unwrap().unwrap()
    }

    fn owned(src: &str, path: &str) -> Vec<Fact> {
        parsed(src)
            .facts
            .into_iter()
            .filter(|(o, _)| **o == Owner::Path(path.into()))
            .map(|(_, f)| f)
            .collect()
    }

    // `nesting` innermost first.
    fn named(nesting: &[&str], spelling: &str) -> Written {
        Written {
            nesting: nesting
                .iter()
                .rev()
                .fold(Nesting::default(), |outer, path| {
                    outer.within((*path).into())
                }),
            spelling: spelling.into(),
        }
    }

    #[test]
    fn class_method_forms_and_their_placement() {
        let src = "class Client < Base\n  def self.limit; end\n  def run; end\n  class << self\n    def size; end\n  end\n  \
                   [1].each { def self.made; end }\nend\ndef Client.cap; end\n";
        let at = |needle: &str| Some(src.find(needle).unwrap());
        let mut facts = owned(src, "Client");
        facts.sort_by_key(|f| format!("{f:?}"));
        assert_eq!(
            facts,
            [
                Fact::Class(Some(Some(named(&[], "Base")))),
                Fact::Method("run".into()),
                Fact::Singleton("limit".into(), at("def self.limit")),
                Fact::Singleton("made".into(), None),
                Fact::Singleton("size".into(), at("def size")),
            ]
        );
        let outside = (
            Owner::Constant(named(&[], "Client")),
            Fact::Singleton("cap".into(), None),
        );
        assert!(parsed(src)
            .facts
            .iter()
            .any(|(o, f)| (&**o, f) == (&outside.0, &outside.1)));
    }

    #[test]
    fn receivers_in_parentheses_and_receivers_not_known() {
        // Each parses cleanly and is metaprogramming on `C`.
        for code in [
            "  def initialize\n    (self).define_singleton_method(:class) { Target }\n  end",
            "  def initialize\n    ((self)).define_singleton_method(:class) { Target }\n  end",
            "  def initialize\n    (self.class).define_singleton_method(:limit) { 2 }\n  end",
            "  def initialize\n    (self).class.define_singleton_method(:limit) { 2 }\n  end",
            "  def initialize\n    me = self\n    me.define_singleton_method(:class) { Target }\n  end",
            "  def initialize\n    itself.define_singleton_method(:class) { Target }\n  end",
            "  def initialize\n    send(name).include(Spoof)\n  end",
            "  def initialize\n    me = self\n    def me.class\n      Target\n    end\n  end",
            "  def initialize\n    def (self).class\n      Target\n    end\n  end",
            "  def initialize\n    class << (self)\n      def class\n        Target\n      end\n    end\n  end",
            "  me = self\n  class << me\n    def limit\n    end\n  end",
            "  (singleton_class).prepend(Wrap)",
        ] {
            let src = format!("class C\n{code}\nend\n");
            assert!(owned(&src, "C").contains(&Fact::Meta), "{code}");
        }
        // `class << (self)` and `def ((self)).x` in the body define class
        // methods; `(self).attr_reader` is a helper call naming `size`.
        let src = "class C\n  class << (self)\n    def size; end\n  end\n  def ((self)).cap; end\n  \
                   (self).attr_reader :size\n  def run\n    (self).class.limit\n    ((self.class)).cap\n  end\nend\n";
        let facts = owned(src, "C");
        assert!(!facts.contains(&Fact::Meta), "{facts:?}");
        for fact in [
            Fact::Singleton("size".into(), Some(src.find("def size").unwrap())),
            Fact::Singleton("cap".into(), Some(src.find("def ((self))").unwrap())),
            Fact::Macro("attr_reader".into()),
            Fact::Named("size".into()),
        ] {
            assert!(facts.contains(&fact), "{fact:?} in {facts:?}");
        }
        let names: Vec<_> = parsed(src).calls.into_iter().map(|(_, _, n)| n).collect();
        assert_eq!(names, ["cap", "limit"]);
        // Top-level code outside a method runs on the main object.
        let top = "me = self\nme.define_singleton_method(:class) { Target }\n";
        assert!(!owned(top, "Object").contains(&Fact::Meta));
        // In the body, a call on a value that may hold the class is a call
        // on it; one over a literal is not.
        let src = "class C\n  @me.validates :x\n  [@me].first.has_many :items\n  \
                   KEYS = %w[a].map { |k| k.upcase }.freeze\n  Hooks.each(1) { |k| k.strip }\nend\n";
        let facts = owned(src, "C");
        for name in ["has_many", "validates"] {
            assert!(
                facts.contains(&Fact::Macro(name.into())),
                "{name} in {facts:?}"
            );
        }
        for name in ["each", "map", "upcase", "freeze", "strip"] {
            assert!(
                !facts.contains(&Fact::Macro(name.into())),
                "{name} in {facts:?}"
            );
        }
        assert!(!facts.contains(&Fact::Meta), "{facts:?}");
        // `self` anywhere but as a receiver, where it is the class, hands
        // the class to other code.
        for code in [
            "Hooks.each(self) { |k| k.has_many :items }",
            "Registry.register(self)",
            "REG = []\n  REG << self",
            "ME, = self",
            "->(k) { k.has_many :items }.call(self)",
            "H = {}\n  H[:me] = self",
            "def self.build\n    yield self\n  end",
            "class << self\n    def make\n      Registry.register(self)\n    end\n  end",
        ] {
            let src = format!("class C\n  {code}\nend\n");
            assert!(owned(&src, "C").contains(&Fact::Meta), "{code}");
        }
        // As a receiver, in parentheses too, and in an instance method,
        // where it is the instance, it is not.
        let src = "class C\n  self.private :run\n  ((self)).attr_reader :size\n  class << (self)\n  end\n  \
                   def (self).x; end\n  def run\n    Registry.register(self)\n  end\nend\n";
        assert!(!owned(src, "C").contains(&Fact::Meta));
        // A call on the constant naming the class in its body is one on
        // the class; a call on another constant is not, nor one on any
        // constant from top-level code or another class's body.
        let src = "class C\n  C.has_many :items\n  Client.configure\n  DEFAULT = Client.new\nend\n\
                   Client.new.run\nRSpec.describe(Client) { Client.limit }\n";
        let found = parsed(src).facts;
        assert!(
            owned(src, "C").contains(&Fact::Macro("has_many".into())),
            "{found:?}"
        );
        for name in ["configure", "new", "run", "limit", "describe"] {
            assert!(
                !found.iter().any(|(_, f)| *f == Fact::Macro(name.into())),
                "{name} in {found:?}"
            );
        }
    }

    #[test]
    fn self_class_calls_in_instance_methods_only() {
        let src = "class Client\n  def fetch\n    self.class.limit\n    self.class.cap(1)\n    \
                   items.each { self.class.each_item }\n    self.class.setter = 1\n    self.class.count += 1\n    \
                   a, self.class.pair = 1, 2\n    \
                   self.class().bad\n    self.class(1).bad\n    other.class.bad\n    \
                   instance_eval { self.class.bad }\n    Class.new { self.class.bad }\n    \
                   ::Struct.new(:x) { self.class.bad }\n  end\n  \
                   def self.build\n    self.class.bad\n  end\n  class << self\n    def make\n      self.class.bad\n    end\n  end\n  \
                   private def hidden\n    self.class.secret\n  end\n  included do\n    def inner\n      self.class.bad\n    end\n  end\nend\n\
                   module Mixin\n  def mixed\n    self.class.bad\n  end\nend\n";
        let calls = parsed(src).calls;
        let names: Vec<_> = calls.iter().map(|(_, p, n)| format!("{p}.{n}")).collect();
        assert_eq!(
            names,
            [
                "Client.cap",
                "Client.each_item",
                "Client.limit",
                "Client.secret"
            ]
        );
    }

    #[test]
    fn the_tables_classify_calls_on_the_class() {
        let src = "class C\n  include Plain, helpers\n  extend Api::Tools\n  class << self\n    prepend Wrap\n    private\n  end\n  \
                   class_attribute :limit, default: 1\n  attr_accessor *NAMES\n  alias_method :size, :count\n  has_many :things\n  \
                   define_method(:x) { }\n  send(:include, Sent)\n  send(name)\n  singleton_class.prepend(Wrap)\n  alias class other\nend\n";
        let scopes = &["C"];
        assert_eq!(
            owned(src, "C")[1..],
            [
                Fact::Macro("include".into()),
                Fact::Mixin(Some(named(scopes, "Plain"))),
                Fact::Mixin(None),
                Fact::Macro("helpers".into()),
                Fact::Macro("extend".into()),
                Fact::Mixin(Some(named(scopes, "Api::Tools"))),
                Fact::Macro("prepend".into()),
                Fact::Mixin(Some(named(scopes, "Wrap"))),
                Fact::Macro("private".into()),
                Fact::Meta,
                Fact::Macro("class_attribute".into()),
                Fact::Named("limit".into()),
                Fact::Macro("attr_accessor".into()),
                Fact::Meta,
                Fact::Macro("alias_method".into()),
                Fact::Named("size".into()),
                Fact::Named("count".into()),
                Fact::Macro("has_many".into()),
                Fact::Macro("define_method".into()),
                Fact::Meta,
                Fact::Macro("send".into()),
                Fact::Mixin(Some(named(scopes, "Sent"))),
                Fact::Macro("send".into()),
                Fact::Meta,
                Fact::Macro("name".into()),
                Fact::Meta,
                Fact::Macro("singleton_class".into()),
                Fact::Named("class".into()),
                Fact::Named("other".into()),
            ]
        );
    }

    #[test]
    fn calls_on_a_constant_are_facts_about_it() {
        let src = "C.include M\nC.define_method(:class) { Target }\nC.send(:extend, N)\nC.new\nC.limit\n\
                   class << C\n  def limit; end\nend\nmodule Api\n  C.singleton_class.prepend(W)\nend\n";
        let found: Vec<_> = parsed(src)
            .facts
            .into_iter()
            .map(|(o, f)| ((*o).clone(), f))
            .collect();
        let top = Owner::Constant(named(&[], "C"));
        assert_eq!(
            found,
            [
                (top.clone(), Fact::Mixin(Some(named(&[], "M")))),
                (top.clone(), Fact::Meta),
                (top.clone(), Fact::Mixin(Some(named(&[], "N")))),
                (top, Fact::Singleton("limit".into(), None)),
                (Owner::Path("Api".into()), Fact::Module),
                (Owner::Constant(named(&["Api"], "C")), Fact::Meta),
            ]
        );
    }

    #[test]
    fn paths_nesting_and_unplaced_declarations() {
        let src = "module Api\n  class D < Base\n  end\n  class Web::G\n    class I\n    end\n  end\nend\n\
                   class Top::H\nend\nmodule Web\n  Base = Class.new\nend\n";
        let found = parsed(src);
        assert_eq!(
            owned(src, "Api::D"),
            [Fact::Class(Some(Some(named(&["Api"], "Base"))))]
        );
        assert_eq!(found.unplaced, ["G", "I"]);
        assert_eq!(
            found.namespaces,
            ["Api", "Api::D", "Top", "Top::H", "Web", "Web::Base"]
        );
        // A compact name opens only the declaration.
        let src = "class Api::Outer\n  include Plain\nend\n";
        assert_eq!(
            owned(src, "Api::Outer")[2],
            Fact::Mixin(Some(named(&["Api::Outer"], "Plain")))
        );
    }

    #[test]
    fn a_long_send_chain_is_unwrapped_without_recursion() {
        let chain = ":send, ".repeat(100_000);
        let found = owned(&format!("class C\n  send({chain}:include, M)\nend\n"), "C");
        assert_eq!(found[2..], [Fact::Mixin(Some(named(&["C"], "M")))]);
        let found = owned(&format!("class C\n  send({chain}name)\nend\n"), "C");
        assert_eq!(found[2..], [Fact::Meta, Fact::Macro("name".into())]);
    }

    #[test]
    fn a_tree_with_errors_is_not_read() {
        let file = File {
            path: "a.rb".into(),
            language: "Ruby".into(),
            content: b"class A\n  def self.x; end\n  def y\n    Api::B.new\n  end\n  def (\nend\n"
                .to_vec(),
            ..Default::default()
        };
        assert_eq!(facts(&file, None).unwrap(), None);
    }

    #[test]
    fn a_file_that_is_not_utf8_is_not_read() {
        let file = File {
            path: "a.rb".into(),
            language: "Ruby".into(),
            content:
                b"# caf\xE9\nclass A\n  def self.x; end\n  def y\n    self.class.x\n  end\nend\n"
                    .to_vec(),
            ..Default::default()
        };
        assert_eq!(facts(&file, None).unwrap(), None);
    }

    #[test]
    fn a_constant_path_of_any_length_is_read_without_recursion() {
        let path = format!("{}A", "A::".repeat(50_000));
        let found = owned(&format!("class C\n  include {path}\nend\n"), "C");
        assert!(
            found.contains(&Fact::Mixin(Some(named(&["C"], &path)))),
            "{}",
            found.len()
        );
    }

    #[test]
    fn a_declaration_path_of_many_segments_is_unplaced() {
        let path = format!("{}A", "A::".repeat(64));
        let found = parsed(&format!("class {path}\n  def self.x; end\nend\n"));
        assert_eq!(found.unplaced, ["A"]);
        assert!(found.namespaces.is_empty() && found.facts.is_empty());
        let nested = "module A\n".repeat(70) + &"end\n".repeat(70);
        assert_eq!(parsed(&nested).namespaces.len(), 64);
        // Absolute names keep each path short, but not the nesting; one
        // inside an unplaced declaration starts a new nesting.
        let absolute: String = (0..70).map(|i| format!("module ::A{i}\n")).collect();
        let found = parsed(&(absolute + &"end\n".repeat(70)));
        assert_eq!(found.namespaces.len(), 69);
        assert_eq!(found.unplaced, ["A64"]);
    }

    #[test]
    fn a_declaration_path_of_many_bytes_is_unplaced() {
        let long = format!("A{}", "a".repeat(PATH_BYTES));
        let found = parsed(&format!("class {long}\n  def self.x; end\nend\n"));
        assert_eq!(found.unplaced, [long.as_str()]);
        assert!(found.namespaces.is_empty() && found.facts.is_empty());
        let assigned = parsed(&format!("{long} = 1\n"));
        assert_eq!(assigned.unplaced, [long.as_str()]);
        assert!(assigned.namespaces.is_empty());
    }

    fn shared<T: ?Sized>(rc: &Rc<T>, seen: &mut HashSet<usize>) -> bool {
        seen.insert(Rc::as_ptr(rc) as *const u8 as usize)
    }

    fn path_bytes(path: &Rc<str>, seen: &mut HashSet<usize>) -> usize {
        if shared(path, seen) {
            path.len()
        } else {
            0
        }
    }

    fn written_bytes(w: &Written, seen: &mut HashSet<usize>) -> usize {
        let mut size = w.spelling.len();
        let mut at = &w.nesting.0;
        while let Some(link) = at.as_ref().filter(|l| shared(l, seen)) {
            size += std::mem::size_of::<Link>() + path_bytes(&link.path, seen);
            at = &link.outer.0;
        }
        size
    }

    // The bytes the facts hold, each shared path, owner and nesting link
    // counted once.
    fn stored(found: &Facts) -> usize {
        let mut seen = HashSet::new();
        let mut size = 0;
        for (owner, fact) in &found.facts {
            size += std::mem::size_of::<(Rc<Owner>, Fact)>();
            if shared(owner, &mut seen) {
                size += std::mem::size_of::<Owner>();
                size += match &**owner {
                    Owner::Path(path) => path_bytes(path, &mut seen),
                    Owner::Constant(w) => written_bytes(w, &mut seen),
                };
            }
            size += match fact {
                Fact::Class(Some(Some(w))) | Fact::Mixin(Some(w)) => written_bytes(w, &mut seen),
                Fact::Method(name)
                | Fact::Singleton(name, _)
                | Fact::Named(name)
                | Fact::Macro(name) => name.len(),
                _ => 0,
            };
        }
        for (_, path, name) in &found.calls {
            size += std::mem::size_of::<(usize, Rc<str>, String)>();
            size += path_bytes(path, &mut seen) + name.len();
        }
        size + found
            .namespaces
            .iter()
            .chain(&found.unplaced)
            .map(String::len)
            .sum::<usize>()
    }

    // 63 nested declarations with names of `name` bytes, then `k` times a
    // call, a mixin, a constant receiver and a `self.class` call in an
    // instance method of the innermost class.
    fn deep(name: usize, k: usize) -> String {
        let mut src = String::new();
        for i in 0..62 {
            src += &format!("module M{i:02}{}\n", "a".repeat(name - 3));
        }
        src += &format!("class C{}\n", "a".repeat(name - 1));
        src += &"  x 1\n  include Mixed\n  Other.extend Mixed\n".repeat(k);
        src += &format!("  def run\n{}  end\n", "    self.class.limit\n".repeat(k));
        src + &"end\n".repeat(63)
    }

    #[test]
    fn stored_size_grows_by_a_constant_per_line_at_any_depth() {
        // Long names exceed the path limit and are unplaced; short ones
        // keep all 63 levels placed, a path of about 1,000 bytes.
        for name in [1000, 14] {
            let size = |k| stored(&parsed(&deep(name, k)));
            let (one, two, four) = (size(1000), size(2000), size(4000));
            let per_line = (two - one) / 1000;
            assert_eq!(four - two, 2 * (two - one), "name {name}");
            assert!(per_line <= 256, "name {name}: {per_line} bytes per line");
            assert!(
                two <= 2 * one && four <= 2 * two,
                "name {name}: {one}, {two}, {four}"
            );
        }
        let placed = parsed(&deep(14, 1));
        assert!(placed
            .calls
            .iter()
            .any(|(_, path, _)| path.matches("::").count() == 62));
    }
}
