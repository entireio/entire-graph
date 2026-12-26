//! Ruby class-method facts read from the syntax tree: which declarations
//! define a class method, what each class inherits and mixes in, and which
//! instance methods call a class method through `self.class.<name>`.
//! Offsets are node starts, matching the symbols' source start bytes.
use super::*;
use std::collections::HashMap;
use std::rc::Rc;

/// How a module is mixed into a class.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mix {
    /// `include M`: instance methods only, but an `included` hook may run.
    Include,
    /// `prepend M` in the class body: instance methods, and a hook.
    Prepend,
    /// `extend M`, or `include`/`extend` on the singleton class: the
    /// module's methods become class methods after the class's own.
    Extend,
    /// `prepend M` on the singleton class: the module's methods win over
    /// the class's own class methods, wherever the call is written.
    SingletonPrepend,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Mixin {
    /// Start byte of the call.
    pub(crate) at: usize,
    pub(crate) kind: Mix,
    /// The module constant as written; `None` for any other argument.
    pub(crate) constant: Option<String>,
}

/// A `class` or `module` declaration.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Class {
    /// Start byte of the declaration.
    pub(crate) start: usize,
    pub(crate) module: bool,
    /// The declared name without its scope, `Base` for `class Api::Base`.
    pub(crate) name: String,
    /// The declared name as written, `Api::Base` for `class Api::Base`.
    pub(crate) spelling: String,
    /// Lexical path, `Api::Base` for `class Base` inside `module Api`.
    /// Unknown for a compact name such as `class Api::Base` inside another
    /// module, where `Api` may be nested or top level, until every file's
    /// namespaces are known.
    pub(crate) path: Option<String>,
    /// Lexical paths of the declarations it is written in, innermost first
    /// and without the top level, where its superclass and compact name are
    /// looked up: `[Api::Outer]` inside `class Api::Outer`, which does not
    /// open `Api`. Unknown inside a declaration whose own path is unknown.
    pub(crate) nesting: Option<Vec<String>>,
    /// The superclass when it is a constant such as `Base` or `Api::Base`.
    pub(crate) superclass: Option<String>,
    /// Its ancestors may supply a constant: it has a superclass, or the
    /// body includes or prepends a module.
    pub(crate) ancestored: bool,
    /// Modules the body mixes in, in source order.
    pub(crate) mixins: Vec<Mixin>,
    /// (call start, method name) for each body call outside the known ones
    /// that names a method by a literal symbol or string argument, such as
    /// `class_attribute :limit`.
    pub(crate) named: Vec<(usize, String)>,
    /// The body defines an instance method named `class`.
    pub(crate) defines_class: bool,
    /// Instance methods a module body defines by name.
    pub(crate) defines: Vec<String>,
    /// A module body may define instance methods whose names the tree does
    /// not spell out: `define_method(name)`, a macro such as `delegate`, or
    /// `method_missing`.
    pub(crate) opaque: bool,
    /// A module body that may add or replace class methods of the class
    /// that mixes it in: an `included`, `extended` or `prepended` hook whose
    /// body can, or an `extend` that may bring one. A hook whose body
    /// cannot does not count.
    pub(crate) hook: bool,
}

/// Where a class whose methods may change is named.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Site {
    /// The declaration starting here, from inside its body.
    Decl(usize),
    /// A constant as written, looked up from the lexical paths it is
    /// written in, innermost first.
    Constant {
        nesting: Vec<String>,
        spelling: String,
    },
    /// Only the name without its scope is known.
    Name(String),
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Facts {
    /// Classes and modules, by start byte.
    pub(crate) classes: Vec<Class>,
    /// Known lexical paths of classes and modules, with their prefixes.
    pub(crate) namespaces: Vec<String>,
    /// Start bytes of method declarations that define a class method:
    /// `def self.x`, `def Name.x` inside `class Name`, and `def x` inside
    /// `class << self`.
    pub(crate) class_methods: Vec<usize>,
    /// (instance method start byte, method name) for each
    /// `self.class.<name>` call in an instance method declared in a class body.
    pub(crate) class_calls: Vec<(usize, String)>,
    /// Classes and class-method names the tree cannot place: defined or
    /// changed outside the class body or in one of its blocks, private, or
    /// named in a file that does not parse. `None` stands for every method
    /// of that class.
    pub(crate) unknown: Vec<(Site, Option<String>)>,
    /// Classes and modules a call such as `Api.include Consts` gives
    /// ancestors from outside their body.
    pub(crate) mixed: Vec<Site>,
}

#[derive(Clone, Copy)]
enum Scope<'s> {
    /// Directly in a class body: the class start and its name node text.
    Class(usize, &'s [u8]),
    /// Directly in `class << self` of the class starting here.
    Singleton(usize),
    /// In a block of a class body, where `self` is usually still the class.
    ClassBlock(usize),
    /// Directly in a module body.
    Module(usize),
    /// Directly in `class << self` of the module starting here.
    ModuleSingleton(usize),
    /// Inside an instance method of a class, where `self.class` is that class.
    Instance(usize),
    /// Anywhere else, including where `self` is rebound.
    Other,
}

// Class-body calls known not to define a class method.
const PLAIN: &[&[u8]] = &[
    b"attr",
    b"attr_reader",
    b"attr_writer",
    b"attr_accessor",
    b"alias_method",
    b"define_method",
    b"private",
    b"public",
    b"protected",
    b"private_constant",
    b"public_constant",
    b"require",
    b"require_relative",
];

// Self calls in a class body that can define or replace a class method on
// the class itself, ahead of the ones its body declares.
const REDEFINES: &[&[u8]] = &[
    b"define_singleton_method",
    b"instance_eval",
    b"instance_exec",
    b"class_eval",
    b"class_exec",
    b"module_eval",
    b"module_exec",
    b"send",
    b"__send__",
    b"public_send",
];

// Calls in `class << self` that can define a class method whose name the
// call does not spell out.
const SINGLETON_DEFINES: &[&[u8]] = &[
    b"define_method",
    b"alias_method",
    b"remove_method",
    b"undef_method",
];

// Calls on a class constant, such as `Client.extend Limits`, that can add,
// replace or hide its class methods.
const MUTATORS: &[&[u8]] = &[
    b"extend",
    b"include",
    b"prepend",
    b"define_singleton_method",
    b"singleton_class",
    b"instance_eval",
    b"instance_exec",
    b"class_eval",
    b"class_exec",
    b"module_eval",
    b"module_exec",
    b"send",
    b"__send__",
    b"public_send",
    b"private_class_method",
    b"public_class_method",
    b"const_set",
];

// Module singleton methods Ruby runs when the module is mixed in.
const HOOKS: &[&[u8]] = &[
    b"included",
    b"extended",
    b"prepended",
    b"append_features",
    b"prepend_features",
    b"extend_object",
];

// Module-body calls that register a hook or give the module singleton
// methods that may be one.
const HOOK_CALLS: &[&[u8]] = &[
    b"included",
    b"extended",
    b"prepended",
    b"class_methods",
    b"extend",
    b"define_singleton_method",
    b"instance_eval",
    b"instance_exec",
    b"class_eval",
    b"class_exec",
    b"module_eval",
    b"module_exec",
    b"send",
    b"__send__",
    b"public_send",
];

// Module-body calls known to define no instance method under a new name.
const MODULE_PLAIN: &[&[u8]] = &[
    b"module_function",
    b"autoload",
    b"freeze",
    b"puts",
    b"warn",
    b"raise",
    b"private_class_method",
    b"public_class_method",
    b"remove_method",
    b"undef_method",
];

const ATTRS: &[&[u8]] = &[b"attr", b"attr_reader", b"attr_writer", b"attr_accessor"];

// A receiver without parentheses around it.
fn unwrapped(node: Node) -> Option<Node> {
    if node.ty() != b"parenthesized_statements" {
        return Some(node);
    }
    let mut inner = node.children().into_iter();
    let first = inner.next()?;
    inner.next().is_none().then_some(first)
}

// A constant path as written, `Api::Client` or `::Client`, when every
// segment is a constant.
fn spelled(node: Node, src: &[u8]) -> Option<String> {
    let whole = match node.ty() {
        b"constant" => true,
        b"scope_resolution" => {
            node.field(b"name").is_some_and(|n| n.ty() == b"constant")
                && node
                    .field(b"scope")
                    .map_or(true, |scope| spelled(scope, src).is_some())
        }
        _ => false,
    };
    whole.then(|| String::from_utf8_lossy(node.text(src)).into_owned())
}

// The class a receiver names, `Client` for `Client`, `Api::Client`,
// `::Client` or `(Api::Client)`: a constant looked up from the enclosing
// namespace when that is known, else only the name without its scope.
fn receiver_site(node: Node, src: &[u8], nesting: Option<&[String]>) -> Option<Site> {
    let node = unwrapped(node)?;
    let leaf = match node.ty() {
        b"constant" => node,
        b"scope_resolution" => node.field(b"name")?,
        _ => return None,
    };
    let name = || String::from_utf8_lossy(leaf.text(src)).into_owned();
    Some(match (spelled(node, src), nesting) {
        (Some(spelling), Some(nesting)) => Site::Constant {
            nesting: nesting.to_vec(),
            spelling,
        },
        _ => Site::Name(name()),
    })
}

// A literal method name: `:limit`, `:"limit"` or `"limit"`.
fn literal_name(node: Node, src: &[u8]) -> Option<String> {
    match node.ty() {
        b"simple_symbol" => Some(
            String::from_utf8_lossy(node.text(src))
                .trim_start_matches(':')
                .to_owned(),
        ),
        b"string" | b"delimited_symbol" => {
            let parts = node.children();
            if parts.iter().any(|p| p.ty() != b"string_content") {
                return None;
            }
            Some(
                parts
                    .iter()
                    .map(|p| String::from_utf8_lossy(p.text(src)))
                    .collect(),
            )
        }
        _ => None,
    }
}

fn arguments(call: Node) -> Vec<Node> {
    call.field(b"arguments")
        .map_or_else(Vec::new, |a| a.children())
}

// The method names a call's literal symbol and string arguments spell.
fn literal_names(call: Node, src: &[u8]) -> Vec<String> {
    arguments(call)
        .into_iter()
        .filter_map(|a| literal_name(a, src))
        .collect()
}

// The instance-method names a definition call such as `attr_reader :x`,
// `define_method(:x)` or `alias_method :x, :y` gives, when written out.
fn defined_names(method: &[u8], call: Node, src: &[u8]) -> Vec<String> {
    match method {
        _ if ATTRS.contains(&method) => literal_names(call, src),
        b"define_method" | b"alias_method" => arguments(call)
            .into_iter()
            .next()
            .and_then(|a| literal_name(a, src))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

// The new name an `alias new old` declares.
fn alias_name(n: Node, src: &[u8]) -> Option<String> {
    let name = n.field(b"name")?;
    literal_name(name, src).or_else(|| Some(String::from_utf8_lossy(name.text(src)).into_owned()))
}

// The modules a mixin call names, each with its constant when it is one.
fn mixins(call: Node, src: &[u8], kind: Mix) -> Vec<Mixin> {
    arguments(call)
        .into_iter()
        .map(|a| Mixin {
            at: call.start(),
            kind,
            constant: spelled(a, src),
        })
        .collect()
}

// The method names a visibility call such as `private_class_method :x` or
// `private def x` affects; `None` when an argument is not a literal name.
fn visibility_names(call: Node, src: &[u8]) -> Vec<Option<String>> {
    arguments(call)
        .into_iter()
        .map(|a| match a.ty() {
            b"method" | b"singleton_method" => a
                .field(b"name")
                .map(|n| String::from_utf8_lossy(n.text(src)).into_owned()),
            _ => literal_name(a, src),
        })
        .collect()
}

// The methods `class << self` declares after a bare `private` or
// `protected`, which an explicit receiver such as `self.class` cannot call.
fn hidden_in_singleton(n: Node, src: &[u8]) -> Vec<String> {
    let body = n.field(b"body").unwrap_or(n);
    let mut hidden = false;
    let mut out = Vec::new();
    for statement in body.children() {
        match statement.ty() {
            b"identifier" => match statement.text(src) {
                b"private" | b"protected" => hidden = true,
                b"public" => hidden = false,
                _ => {}
            },
            b"method" if hidden => out.extend(
                statement
                    .field(b"name")
                    .map(|n| String::from_utf8_lossy(n.text(src)).into_owned()),
            ),
            _ => {}
        }
    }
    out
}

// Whether a class or module body may include or prepend a module itself,
// also under a condition, in a block or through `send`. Nested
// declarations have bodies of their own.
fn mixes_in(n: Node, src: &[u8]) -> bool {
    let mut stack = n
        .field(b"body")
        .map_or_else(Vec::new, |body| body.children());
    while let Some(node) = stack.pop() {
        match node.ty() {
            b"class" | b"module" | b"method" | b"singleton_method" | b"singleton_class" => {}
            b"call"
                if matches!(
                    self_call(node, src),
                    Some(
                        b"include"
                            | b"prepend"
                            | b"const_set"
                            | b"send"
                            | b"__send__"
                            | b"public_send"
                    )
                ) =>
            {
                return true
            }
            _ => stack.extend(node.children()),
        }
    }
    false
}

// `Struct` or `::Struct`.
fn constant(node: Node, src: &[u8]) -> Option<&[u8]> {
    match node.ty() {
        b"constant" => Some(node.text(src)),
        b"scope_resolution" if node.field(b"scope").is_none() => {
            Some(node.field(b"name")?.text(src))
        }
        _ => None,
    }
}

// Blocks evaluated with another `self`: the receiver, or a new class.
fn rebinds_self(call: Node, src: &[u8]) -> bool {
    let method = call.field(b"method").map_or(&b""[..], |m| m.text(src));
    let receiver = call.field(b"receiver").and_then(|r| constant(r, src));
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

// The method of a receiver-less or self-receiver call such as `extend Helpers`.
fn self_call<'s>(call: Node, src: &'s [u8]) -> Option<&'s [u8]> {
    if call
        .field(b"receiver")
        .is_some_and(|receiver| receiver.ty() != b"self")
    {
        return None;
    }
    Some(call.field(b"method")?.text(src))
}

// A call on the singleton class, as in `singleton_class.prepend M`.
fn singleton_class_call<'s>(call: Node, src: &'s [u8]) -> Option<&'s [u8]> {
    let receiver = call.field(b"receiver")?;
    let named = match receiver.ty() {
        b"identifier" => receiver.text(src) == b"singleton_class",
        b"call" => {
            self_call(receiver, src) == Some(b"singleton_class")
                && receiver
                    .field(b"arguments")
                    .map_or(true, |a| a.children().is_empty())
        }
        _ => false,
    };
    named.then(|| call.field(b"method").map_or(&b""[..], |m| m.text(src)))
}

// Children of `n` except the node of `field`, such as the method name of
// a call, which is no reference to a variable.
fn children_but(n: Node, field: &[u8]) -> Vec<Node> {
    let skip = n.field(field).map(|f| (f.start(), f.end()));
    n.children()
        .into_iter()
        .filter(|c| Some((c.start(), c.end())) != skip)
        .collect()
}

// The name of a hook's first parameter, `base` in `included(base)`,
// `*args` or `|base|`: `None` without parameters, `Some(None)` for one
// without a name, such as `*` or `...`, which the body can pass on unseen.
fn first_parameter(params: Option<Node>, src: &[u8]) -> Option<Option<&[u8]>> {
    let first = params?.children().into_iter().next()?;
    Some(match first.ty() {
        b"identifier" => Some(first.text(src)),
        _ => first.field(b"name").map(|n| n.text(src)),
    })
}

// Calls that reach the hook's local variables by name at run time, or run
// a method the call does not spell out.
const REFLECTS: &[&[u8]] = &[
    b"eval",
    b"binding",
    b"local_variable_get",
    b"send",
    b"__send__",
    b"public_send",
];

// Whether a hook body may add or replace class methods of the class that
// mixes the module in: it uses the hook's parameter, which is that class,
// calls something on `singleton_class`, or calls `super`, which passes
// the class on. In the block form `self` is that class, so a call without
// a receiver, `self`, `def self.` or `class << self` counts too.
fn hook_mutates(body: Vec<Node>, param: Option<&[u8]>, on_self: bool, src: &[u8]) -> bool {
    let mut stack = body;
    while let Some(n) = stack.pop() {
        let found = match n.ty() {
            b"identifier" => {
                let text = n.text(src);
                Some(text) == param
                    || text == b"singleton_class"
                    || REFLECTS.contains(&text)
                    || on_self
            }
            b"super" => true,
            b"self" => on_self,
            b"call" => {
                let method = n.field(b"method").map_or(&b""[..], |m| m.text(src));
                let bare = n.field(b"receiver").is_none();
                method == b"singleton_class" || REFLECTS.contains(&method) || (bare && on_self)
            }
            _ => false,
        };
        if found {
            return true;
        }
        stack.extend(match n.ty() {
            b"call" => children_but(n, b"method"),
            b"method" | b"singleton_method" | b"alias" => children_but(n, b"name"),
            _ => n.children(),
        });
    }
    false
}

// `def self.included(base)` and its siblings.
fn def_hook_mutates(method: Node, src: &[u8]) -> bool {
    let params = method.field(b"parameters");
    let Some(param) = first_parameter(params, src).unwrap_or(Some(b"")) else {
        return true;
    };
    let param = (!param.is_empty()).then_some(param);
    let skip: Vec<_> = [method.field(b"name"), method.field(b"object"), params]
        .into_iter()
        .flatten()
        .map(|f| (f.start(), f.end()))
        .collect();
    let body = method
        .children()
        .into_iter()
        .filter(|c| !skip.contains(&(c.start(), c.end())))
        .collect();
    hook_mutates(body, param, false, src)
}

// `included do ... end`, whose block runs with the class as `self`.
fn block_hook_mutates(block: Node, src: &[u8]) -> bool {
    let params = block.field(b"parameters");
    let Some(param) = first_parameter(params, src).unwrap_or(Some(b"")) else {
        return true;
    };
    let param = (!param.is_empty()).then_some(param);
    hook_mutates(children_but(block, b"parameters"), param, true, src)
}

// The name in `self.class.<name>`. The inner call must be exactly
// `self.class`, without arguments or a block.
fn class_call_name<'s>(call: Node, src: &'s [u8]) -> Option<&'s [u8]> {
    let method = call.field(b"method").filter(|m| m.ty() == b"identifier")?;
    let inner = call.field(b"receiver").filter(|r| r.ty() == b"call")?;
    let is_self_class = inner.field(b"receiver").is_some_and(|r| r.ty() == b"self")
        && inner
            .field(b"method")
            .is_some_and(|m| m.text(src) == b"class")
        && inner.field(b"arguments").is_none()
        && inner.field(b"block").is_none();
    is_self_class.then(|| method.text(src))
}

/// A file that does not parse cleanly yields no class facts, so no edge
/// depends on a recovered tree. Every constant it names is unknown instead,
/// by its name alone, since it may reopen any class of that name.
pub(crate) fn facts(src: &[u8]) -> Facts {
    let mut out = Facts::default();
    let mut parser = Parser::new(unsafe { tree_sitter_ruby() });
    let Some(tree) = parser.parse(src) else {
        return out;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if n.ty() == b"constant" {
                out.unknown.push((
                    Site::Name(String::from_utf8_lossy(n.text(src)).into_owned()),
                    None,
                ));
            }
            stack.extend(n.children());
        }
        out.unknown.sort_unstable();
        out.unknown.dedup();
        return out;
    }
    // Index of each declaration in `out.classes`, by start byte.
    let mut decls: HashMap<usize, usize> = HashMap::new();
    // The flag marks the target of an assignment, which calls the setter.
    // Each entry also carries the lexical paths of the enclosing classes and
    // modules, innermost first, if known.
    let mut stack = vec![(
        root,
        Scope::Other,
        false,
        Some(Rc::new(Vec::<String>::new())),
    )];
    while let Some((n, scope, assigned, nest)) = stack.pop() {
        let mut inner = scope;
        let mut rebound = None;
        let mut inner_nest = nest.clone();
        let nesting = nest.as_deref().map(Vec::as_slice);
        let path = nesting.map(|n| n.first().map_or("", String::as_str));
        if matches!(n.ty(), b"class" | b"module") {
            let name = n.field(b"name");
            let text = String::from_utf8_lossy(name.map_or(&b""[..], |name| name.text(src)));
            let compact = name.is_some_and(|name| name.ty() == b"scope_resolution");
            let inner_path: Option<String> = match (text.strip_prefix("::"), path) {
                (Some(absolute), _) => Some(absolute.into()),
                (None, Some("")) => Some(text.as_ref().into()),
                (None, Some(outer)) if !compact => Some(format!("{outer}::{text}")),
                _ => None,
            };
            // A compact name opens only the declaration, not its scope.
            inner_nest = match (&inner_path, nesting) {
                (Some(own), Some(outer)) => {
                    let mut chain = vec![own.clone()];
                    chain.extend(outer.iter().cloned());
                    Some(Rc::new(chain))
                }
                _ => None,
            };
            // `class Top::H` also shows that `Top` exists.
            let mut known = inner_path.as_deref();
            while let Some(namespace) = known {
                out.namespaces.push(namespace.to_owned());
                known = namespace.rsplit_once("::").map(|(parent, _)| parent);
            }
            // `class A < Struct.new(:x)` names no class to look up.
            let superclass = n
                .field(b"superclass")
                .and_then(|s| s.children().into_iter().next())
                .filter(|s| matches!(s.ty(), b"constant" | b"scope_resolution"))
                .map(|s| String::from_utf8_lossy(s.text(src)).into_owned());
            let leaf = name
                .map(|name| name.field(b"name").unwrap_or(name))
                .map_or(&b""[..], |name| name.text(src));
            decls.insert(n.start(), out.classes.len());
            out.classes.push(Class {
                start: n.start(),
                module: n.ty() == b"module",
                name: String::from_utf8_lossy(leaf).into_owned(),
                spelling: text.into_owned(),
                path: inner_path.clone(),
                nesting: nesting.map(<[String]>::to_vec),
                superclass,
                ancestored: n.field(b"superclass").is_some() || mixes_in(n, src),
                ..Class::default()
            });
        }
        match n.ty() {
            b"class" => {
                let name = n.field(b"name").map_or(&b""[..], |name| name.text(src));
                inner = Scope::Class(n.start(), name);
            }
            b"module" => inner = Scope::Module(n.start()),
            b"singleton_class" => {
                let value = n.field(b"value");
                let on_self = value.is_some_and(|v| v.ty() == b"self");
                inner = match scope {
                    Scope::Class(class, _) if on_self => {
                        for name in hidden_in_singleton(n, src) {
                            out.unknown.push((Site::Decl(class), Some(name)));
                        }
                        Scope::Singleton(class)
                    }
                    Scope::Module(module) if on_self => Scope::ModuleSingleton(module),
                    Scope::ClassBlock(class) if on_self => {
                        out.unknown.push((Site::Decl(class), None));
                        Scope::Other
                    }
                    // `class << Client` opens that class from outside.
                    _ => {
                        if let Some(site) = value.and_then(|v| receiver_site(v, src, nesting)) {
                            out.unknown.push((site, None));
                        }
                        Scope::Other
                    }
                }
            }
            b"method" => {
                let name = n.field(b"name").map(|m| m.text(src));
                inner = match scope {
                    Scope::Class(class, _) => {
                        if name == Some(b"class") {
                            let i = decls[&class];
                            out.classes[i].defines_class = true;
                        }
                        Scope::Instance(n.start())
                    }
                    Scope::Module(module) => {
                        let i = decls[&module];
                        let entry = &mut out.classes[i];
                        entry.defines_class |= name == Some(b"class");
                        entry.opaque |= name == Some(b"method_missing");
                        entry
                            .defines
                            .extend(name.map(|m| String::from_utf8_lossy(m).into_owned()));
                        Scope::Other
                    }
                    Scope::Singleton(..) => {
                        out.class_methods.push(n.start());
                        Scope::Other
                    }
                    // A block in the class body still defines on the class.
                    Scope::ClassBlock(class) => {
                        if name == Some(b"class") {
                            out.classes[decls[&class]].defines_class = true;
                        }
                        Scope::Other
                    }
                    Scope::ModuleSingleton(module) => {
                        if name.is_some_and(|m| HOOKS.contains(&m)) && def_hook_mutates(n, src) {
                            let i = decls[&module];
                            out.classes[i].hook = true;
                        }
                        Scope::Other
                    }
                    _ => Scope::Other,
                }
            }
            b"singleton_method" => {
                let object = n.field(b"object");
                let on_self = object.is_some_and(|o| o.ty() == b"self");
                let method = n
                    .field(b"name")
                    .map(|m| String::from_utf8_lossy(m.text(src)).into_owned());
                match scope {
                    // Inside `class Name` (also nested in a module), `Name`
                    // resolves to the class itself first.
                    Scope::Class(_, name)
                        if on_self || object.is_some_and(|o| o.text(src) == name) =>
                    {
                        out.class_methods.push(n.start())
                    }
                    Scope::ClassBlock(class) if on_self => {
                        out.unknown.push((Site::Decl(class), method))
                    }
                    Scope::Module(module) if on_self => {
                        if method
                            .as_deref()
                            .is_some_and(|m| HOOKS.contains(&m.as_bytes()))
                            && def_hook_mutates(n, src)
                        {
                            let i = decls[&module];
                            out.classes[i].hook = true;
                        }
                    }
                    // `def Client.limit` elsewhere replaces that class method.
                    _ => {
                        if let Some(site) = object.and_then(|o| receiver_site(o, src, nesting)) {
                            out.unknown.push((site, method));
                        }
                    }
                }
                inner = Scope::Other;
            }
            // A definition in a block of a class body may belong to another
            // receiver, such as a class built by a library call, but a call
            // there usually still runs on the class.
            b"block" | b"do_block" => match scope {
                Scope::Class(class, _) | Scope::ClassBlock(class) => {
                    inner = Scope::ClassBlock(class)
                }
                // In `class << self` a block's self is the singleton class,
                // where any definition is a class method.
                Scope::Singleton(class) => {
                    out.unknown.push((Site::Decl(class), None));
                    inner = Scope::ClassBlock(class)
                }
                Scope::ModuleSingleton(module) => {
                    let i = decls[&module];
                    out.classes[i].hook = true;
                    inner = Scope::Other
                }
                _ => {}
            },
            b"assignment" | b"operator_assignment" => {
                // `Base = Class.new` inside `module Web` is the constant
                // `Web::Base`, which lexical lookup finds first; so is
                // `Web::Base = ...` at the top level.
                if let (Some(left), Some(namespace)) = (n.field(b"left"), path) {
                    if matches!(left.ty(), b"constant" | b"scope_resolution") {
                        let name = String::from_utf8_lossy(left.text(src));
                        out.namespaces.push(match name.strip_prefix("::") {
                            Some(absolute) => absolute.to_owned(),
                            None if namespace.is_empty() => name.into_owned(),
                            None => format!("{namespace}::{name}"),
                        });
                    }
                }
                if let Some(left) = n.field(b"left") {
                    stack.push((left, scope, true, nest.clone()));
                    for child in n.children() {
                        if child.start() != left.start() || child.end() != left.end() {
                            stack.push((child, scope, false, nest.clone()));
                        }
                    }
                    continue;
                }
            }
            b"alias" | b"undef" => match scope {
                // `alias` and `undef` in `class << self` replace or remove a
                // class method.
                Scope::Singleton(class) => out.unknown.push((Site::Decl(class), None)),
                Scope::ModuleSingleton(module) => {
                    let i = decls[&module];
                    out.classes[i].hook = true;
                }
                Scope::Class(class, _) | Scope::Module(class) if n.ty() == b"alias" => {
                    let name = alias_name(n, src);
                    let i = decls[&class];
                    let entry = &mut out.classes[i];
                    entry.defines_class |= name.as_deref() == Some("class");
                    entry.defines.extend(name);
                }
                _ => {}
            },
            b"call" => {
                let method = n.field(b"method").map_or(&b""[..], |m| m.text(src));
                if MUTATORS.contains(&method) {
                    if let Some(site) = n
                        .field(b"receiver")
                        .and_then(|r| receiver_site(r, src, nesting))
                    {
                        // Anything but `extend` can give the namespace a
                        // constant, through a block too.
                        if method != b"extend" && method != b"singleton_class" {
                            out.mixed.push(site.clone());
                        }
                        out.unknown.push((site, None));
                    }
                } else if let Some(site) = n
                    .field(b"receiver")
                    .and_then(|r| receiver_site(r, src, nesting))
                {
                    // `Other.class_attribute :limit` may define the class
                    // method it names, wherever it runs.
                    let names = literal_names(n, src);
                    // `Wrap.define_method(name)` defines a method whose
                    // name the tree does not spell out.
                    let computed = matches!(method, b"define_method" | b"alias_method")
                        && names.is_empty()
                        || ATTRS.contains(&method) && names.len() < arguments(n).len();
                    if computed {
                        out.unknown.push((site.clone(), None));
                    }
                    for name in names {
                        out.unknown.push((site.clone(), Some(name)));
                    }
                }
                match scope {
                    Scope::Instance(method) if !assigned => {
                        if let Some(name) = class_call_name(n, src) {
                            out.class_calls
                                .push((method, String::from_utf8_lossy(name).into_owned()));
                        }
                    }
                    Scope::Class(class, _) | Scope::ClassBlock(class) => {
                        let i = decls[&class];
                        if let Some(method) = singleton_class_call(n, src) {
                            match method {
                                b"prepend" => out.classes[i].mixins.extend(mixins(
                                    n,
                                    src,
                                    Mix::SingletonPrepend,
                                )),
                                b"include" | b"extend" => {
                                    out.classes[i].mixins.extend(mixins(n, src, Mix::Extend))
                                }
                                _ => out.unknown.push((Site::Decl(class), None)),
                            }
                        } else if let Some(method) = self_call(n, src) {
                            if defined_names(method, n, src).iter().any(|m| m == "class") {
                                out.classes[i].defines_class = true;
                            }
                            let at = n.start();
                            let named = || literal_names(n, src).into_iter().map(move |m| (at, m));
                            match method {
                                b"private_class_method" | b"public_class_method" => {
                                    for name in visibility_names(n, src) {
                                        out.unknown.push((Site::Decl(class), name));
                                    }
                                }
                                b"include" => {
                                    out.classes[i].mixins.extend(mixins(n, src, Mix::Include))
                                }
                                b"prepend" => {
                                    out.classes[i].mixins.extend(mixins(n, src, Mix::Prepend))
                                }
                                b"extend" => {
                                    out.classes[i].mixins.extend(mixins(n, src, Mix::Extend))
                                }
                                // `define_singleton_method(:limit)` defines
                                // only the method it names, where it runs.
                                b"define_singleton_method" if named().next().is_some() => {
                                    out.classes[i].named.extend(named())
                                }
                                _ if REDEFINES.contains(&method) => {
                                    out.unknown.push((Site::Decl(class), None))
                                }
                                _ if PLAIN.contains(&method) => {}
                                // A call such as `class_attribute :limit` may
                                // define the class method it names. One that
                                // names no method is taken to define none: a
                                // macro rewriting every singleton method is
                                // not modelled.
                                _ => out.classes[i].named.extend(named()),
                            }
                        }
                    }
                    // In `class << self` a call runs on the singleton class,
                    // where it can define a class method directly.
                    Scope::Singleton(class) => {
                        let i = decls[&class];
                        match self_call(n, src) {
                            Some(b"prepend") => {
                                out.classes[i]
                                    .mixins
                                    .extend(mixins(n, src, Mix::SingletonPrepend))
                            }
                            Some(b"include" | b"extend") => {
                                out.classes[i].mixins.extend(mixins(n, src, Mix::Extend))
                            }
                            // `attr_accessor :x` defines only the class
                            // methods it names.
                            Some(
                                b"private" | b"public" | b"protected" | b"attr" | b"attr_reader"
                                | b"attr_writer" | b"attr_accessor",
                            ) => {
                                for name in visibility_names(n, src) {
                                    out.unknown.push((Site::Decl(class), name));
                                }
                            }
                            None => {}
                            // `delegate :limit, to: :config` defines the
                            // class methods it names, where it runs.
                            Some(_) if !literal_names(n, src).is_empty() => {
                                let at = n.start();
                                out.classes[i]
                                    .named
                                    .extend(literal_names(n, src).into_iter().map(|m| (at, m)))
                            }
                            Some(method)
                                if REDEFINES.contains(&method)
                                    || SINGLETON_DEFINES.contains(&method) =>
                            {
                                out.unknown.push((Site::Decl(class), None))
                            }
                            Some(_) => {}
                        }
                    }
                    Scope::Module(module) => {
                        let i = decls[&module];
                        let entry = &mut out.classes[i];
                        if singleton_class_call(n, src).is_some() {
                            entry.hook = true;
                        } else if let Some(method) = self_call(n, src) {
                            let names = defined_names(method, n, src);
                            entry.defines_class |= names.iter().any(|m| m == "class");
                            entry.opaque |= match method {
                                b"define_method" | b"alias_method" => names.is_empty(),
                                _ if ATTRS.contains(&method) => names.len() < arguments(n).len(),
                                b"include" | b"prepend" | b"included" | b"extended"
                                | b"prepended" => false,
                                _ => {
                                    !PLAIN.contains(&method)
                                        && !HOOK_CALLS.contains(&method)
                                        && !MODULE_PLAIN.contains(&method)
                                }
                            };
                            entry.defines.extend(names);
                            match method {
                                b"include" => entry.mixins.extend(mixins(n, src, Mix::Include)),
                                b"prepend" => entry.mixins.extend(mixins(n, src, Mix::Prepend)),
                                // `included do ... end` runs its block on the
                                // class that mixes the module in.
                                b"included" | b"extended" | b"prepended"
                                    if n.field(b"arguments").is_none() =>
                                {
                                    entry.hook |= n
                                        .field(b"block")
                                        .map_or(true, |block| block_hook_mutates(block, src))
                                }
                                _ if HOOK_CALLS.contains(&method) => entry.hook = true,
                                _ => {}
                            }
                        }
                    }
                    // Code in the module's `class << self` may define a hook.
                    Scope::ModuleSingleton(module) => {
                        if !matches!(
                            self_call(n, src),
                            None | Some(
                                b"private"
                                    | b"public"
                                    | b"protected"
                                    | b"attr"
                                    | b"attr_reader"
                                    | b"attr_writer"
                                    | b"attr_accessor"
                            )
                        ) {
                            let i = decls[&module];
                            out.classes[i].hook = true;
                        }
                    }
                    _ => {}
                }
                if rebinds_self(n, src) {
                    rebound = n.field(b"block").map(|b| (b.start(), b.end()));
                }
            }
            _ => {}
        }
        // Every target of `a, self.class.x = ...` is assigned too.
        let targets = assigned
            && matches!(
                n.ty(),
                b"left_assignment_list" | b"destructured_left_assignment" | b"rest_assignment"
            );
        for child in n.children() {
            let other = rebound == Some((child.start(), child.end()));
            let scope = if other { Scope::Other } else { inner };
            stack.push((child, scope, targets, inner_nest.clone()));
        }
    }
    out.classes.sort_unstable_by_key(|c| c.start);
    for class in &mut out.classes {
        class.mixins.sort_unstable_by_key(|m| m.at);
        class.named.sort_unstable();
        class.defines.sort_unstable();
        class.defines.dedup();
    }
    out.namespaces.sort_unstable();
    out.namespaces.dedup();
    out.class_methods.sort_unstable();
    out.class_calls.sort_unstable();
    out.class_calls.dedup();
    out.unknown.sort_unstable();
    out.unknown.dedup();
    out.mixed.sort_unstable();
    out.mixed.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(src: &str, needles: &[&str]) -> Vec<usize> {
        needles.iter().map(|n| src.find(n).unwrap()).collect()
    }

    fn class<'f>(facts: &'f Facts, src: &str, needle: &str) -> &'f Class {
        let start = src.find(needle).unwrap();
        facts.classes.iter().find(|c| c.start == start).unwrap()
    }

    fn mixin(src: &str, needle: &str, kind: Mix, constant: Option<&str>) -> Mixin {
        Mixin {
            at: src.find(needle).unwrap(),
            kind,
            constant: constant.map(str::to_owned),
        }
    }

    #[test]
    fn class_method_forms() {
        let src = "class Client\n  def self.limit; end\n  def Client.cap; end\n  def Other.no; end\n  \
                   def run; end\n  class << self\n    def size; end\n    def self.meta; end\n  end\nend\n\
                   module Tools\n  def self.tool; end\n  class << self\n    def help; end\n  end\nend\n\
                   def self.top; end\n";
        let facts = facts(src.as_bytes());
        assert_eq!(
            facts.class_methods,
            starts(src, &["def self.limit", "def Client.cap", "def size"])
        );
        assert_eq!(
            facts.classes,
            [
                Class {
                    start: src.find("class Client").unwrap(),
                    name: "Client".into(),
                    spelling: "Client".into(),
                    path: Some("Client".into()),
                    nesting: Some(Vec::new()),
                    ..Class::default()
                },
                Class {
                    start: src.find("module Tools").unwrap(),
                    module: true,
                    name: "Tools".into(),
                    spelling: "Tools".into(),
                    path: Some("Tools".into()),
                    nesting: Some(Vec::new()),
                    ..Class::default()
                }
            ]
        );
        assert_eq!(facts.namespaces, ["Client", "Tools"]);
    }

    #[test]
    fn self_class_calls_in_instance_methods_only() {
        let src = "class Client\n  def fetch\n    self.class.limit\n    self.class.cap(1)\n    \
                   items.each { self.class.each_item }\n    self.class.setter = 1\n    self.class.count += 1\n    \
                   a, self.class.pair = 1, 2\n    \
                   self.class().bad\n    self.class(1).bad\n    other.class.bad\n    self.klass.bad\n    \
                   instance_eval { self.class.bad }\n    Class.new { self.class.bad }\n    \
                   ::Struct.new(:x) { self.class.bad }\n  end\n  \
                   def self.build\n    self.class.bad\n  end\n  class << self\n    def make\n      self.class.bad\n    end\n  end\n  \
                   private def hidden\n    self.class.secret\n  end\n  included do\n    def inner\n      self.class.bad\n    end\n  end\nend\n\
                   module Mixin\n  def mixed\n    self.class.bad\n  end\nend\n";
        let facts = facts(src.as_bytes());
        let fetch = src.find("def fetch").unwrap();
        let hidden = src.find("def hidden").unwrap();
        let names = |m: usize| {
            facts
                .class_calls
                .iter()
                .filter(|(at, _)| *at == m)
                .map(|(_, n)| n.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(fetch), ["cap", "each_item", "limit"]);
        assert_eq!(names(hidden), ["secret"]);
        assert_eq!(facts.class_calls.len(), 4, "{:?}", facts.class_calls);
    }

    #[test]
    fn class_paths_and_superclasses() {
        let src = "class A < Base\nend\nclass B < Api::Base\nend\nclass C < Struct.new(:x)\nend\n\
                   module Api\n  class D\n    class E < ::Base\n    end\n  end\n  class Web::G\n    class I\n    end\n  end\nend\n\
                   class ::F\nend\nclass Top::H\nend\n";
        let facts = facts(src.as_bytes());
        let summary: Vec<_> = facts
            .classes
            .iter()
            .filter(|c| !c.module)
            .map(|c| {
                (
                    c.name.as_str(),
                    c.spelling.as_str(),
                    c.path.as_deref(),
                    c.nesting.as_ref().map(|n| n.join(",")),
                    c.superclass.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("A", "A", Some("A"), Some("".into()), Some("Base")),
                ("B", "B", Some("B"), Some("".into()), Some("Api::Base")),
                ("C", "C", Some("C"), Some("".into()), None),
                ("D", "D", Some("Api::D"), Some("Api".into()), None),
                (
                    "E",
                    "E",
                    Some("Api::D::E"),
                    Some("Api::D,Api".into()),
                    Some("::Base")
                ),
                ("G", "Web::G", None, Some("Api".into()), None),
                ("I", "I", None, None, None),
                ("F", "::F", Some("F"), Some("".into()), None),
                ("H", "Top::H", Some("Top::H"), Some("".into()), None),
            ]
        );
        assert_eq!(
            facts.namespaces,
            [
                "A",
                "Api",
                "Api::D",
                "Api::D::E",
                "B",
                "C",
                "F",
                "Top",
                "Top::H"
            ]
        );
    }

    #[test]
    fn mixins_and_prepended_singletons_in_source_order() {
        let src = "class A\n  extend Helpers\n  include Api::Concern, Other\n  prepend Wrap\nend\n\
                   class B\n  class << self\n    include Helpers\n  end\nend\n\
                   class C\n  def self.x; end\n  attr_reader :y\n  private\n  def z; end\nend\n\
                   class F\n  class << self\n    prepend Wrapper\n  end\nend\nclass G\n  singleton_class.prepend Wrapper\nend\n\
                   class H\n  singleton_class.class_eval { def made; end }\nend\n\
                   class I\n  class << self\n    attr_accessor :limit\n    private def hidden; end\n  end\nend\n\
                   class J\n  items.each { extend Helpers }\n  include helpers\nend\n";
        let facts = facts(src.as_bytes());
        assert_eq!(
            class(&facts, src, "class A").mixins,
            [
                mixin(src, "extend Helpers", Mix::Extend, Some("Helpers")),
                mixin(src, "include Api", Mix::Include, Some("Api::Concern")),
                mixin(src, "include Api", Mix::Include, Some("Other")),
                mixin(src, "prepend Wrap\n", Mix::Prepend, Some("Wrap")),
            ]
        );
        assert_eq!(
            class(&facts, src, "class B").mixins,
            [mixin(src, "include Helpers", Mix::Extend, Some("Helpers"))]
        );
        assert!(class(&facts, src, "class C").mixins.is_empty());
        assert!(class(&facts, src, "class C").named.is_empty());
        let j = src.find("class J").unwrap();
        assert_eq!(
            class(&facts, src, "class J").mixins,
            [
                Mixin {
                    at: j + src[j..].find("extend Helpers").unwrap(),
                    kind: Mix::Extend,
                    constant: Some("Helpers".into())
                },
                mixin(src, "include helpers", Mix::Include, None),
            ]
        );
        assert_eq!(
            class(&facts, src, "class F").mixins,
            [mixin(
                src,
                "prepend Wrapper",
                Mix::SingletonPrepend,
                Some("Wrapper")
            )]
        );
        assert_eq!(
            class(&facts, src, "class G").mixins,
            [mixin(
                src,
                "singleton_class.prepend",
                Mix::SingletonPrepend,
                Some("Wrapper")
            )]
        );
        let at = |needle: &str| Site::Decl(src.find(needle).unwrap());
        assert_eq!(
            facts.unknown,
            [
                (at("class H"), None),
                (at("class I"), Some("hidden".to_owned())),
                (at("class I"), Some("limit".to_owned())),
            ]
        );
    }

    #[test]
    fn calls_that_name_a_method() {
        let src = "class A\n  def self.limit; end\n  class_attribute :limit, :size\n  cattr_accessor \"cap\"\n  \
                   scope :active, -> { all }\n  acts_as_list\n  attr_accessor :ignored\n  define_method(:inst) { }\n  \
                   define_singleton_method(:made) { }\n  define_singleton_method(name) { }\n  \
                   tag \"x#{1}\"\n  class << self\n    delegate :limit, to: :config\n    helper\n  end\nend\n";
        let facts = facts(src.as_bytes());
        let at = |needle: &str| src.find(needle).unwrap();
        assert_eq!(
            class(&facts, src, "class A").named,
            [
                (at("class_attribute"), "limit".to_owned()),
                (at("class_attribute"), "size".to_owned()),
                (at("cattr_accessor"), "cap".to_owned()),
                (at("scope"), "active".to_owned()),
                (at("define_singleton_method(:made)"), "made".to_owned()),
                (at("delegate"), "limit".to_owned()),
            ]
        );
        // A dynamic definition leaves every class method unknown.
        assert_eq!(facts.unknown, [(Site::Decl(at("class A")), None)]);
    }

    #[test]
    fn instance_methods_named_class() {
        let src = "class A\n  def class; end\nend\nclass B\n  define_method(:class) { }\nend\n\
                   class C\n  alias class other\nend\nclass D\n  alias_method :class, :other\nend\n\
                   class E\n  attr_reader :class\nend\nclass F\n  def self.class; end\n  def klass; end\nend\n\
                   module G\n  def class; end\nend\nmodule H\n  def other; end\n  attr_writer :size\nend\n";
        let facts = facts(src.as_bytes());
        let defining: Vec<_> = facts
            .classes
            .iter()
            .filter(|c| c.defines_class)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(defining, ["A", "B", "C", "D", "E", "G"]);
        assert_eq!(class(&facts, src, "module H").defines, ["other", "size"]);
    }

    #[test]
    fn module_hooks() {
        let hooked = [
            "module M\n  def self.included(base)\n    base.extend(Limits)\n  end\nend\n",
            "module M\n  def self.extended(klass)\n    klass.singleton_class.prepend(Wrap)\n  end\nend\n",
            "module M\n  class << self\n    def prepended(base)\n      Registry.add(base)\n    end\n  end\nend\n",
            "module M\n  def self.included(*args)\n    args.first.class_eval { }\n  end\nend\n",
            "module M\n  def self.included(base)\n    super\n  end\nend\n",
            "module M\n  def self.included(base)\n    class << base\n      def limit; end\n    end\n  end\nend\n",
            "module M\n  def self.included(base)\n    singleton_class.prepend(Wrap)\n  end\nend\n",
            "module M\n  included(&setup)\nend\n",
            "module M\n  included do\n    extend Limits\n  end\nend\n",
            "module M\n  included do\n    def self.limit; end\n  end\nend\n",
            "module M\n  included do\n    class << self\n      def limit; end\n    end\n  end\nend\n",
            "module M\n  included do |base|\n    Registry.add(base)\n  end\nend\n",
            "module M\n  def self.included(*)\n    Setup.call(*)\n  end\nend\n",
            "module M\n  def self.included(...)\n    Setup.call(...)\n  end\nend\n",
            "module M\n  def self.included(base)\n    eval(\"base.extend(Limits)\")\n  end\nend\n",
            "module M\n  def self.included(base)\n    singleton_class().prepend(Wrap)\n  end\nend\n",
            "module M\n  def self.included(base)\n    Kernel.eval(\"base.extend(Limits)\")\n  end\nend\n",
            "module M\n  def self.included(base)\n    send(:eval, \"base.extend(Limits)\")\n  end\nend\n",
            "module M\n  extend Concern\nend\n",
            "module M\n  included do\n    scope :x\n  end\nend\n",
            "module M\n  class_methods do\n    def limit; end\n  end\nend\n",
            "module M\n  class << self\n    define_method(:included) { }\n  end\nend\n",
            "module M\n  singleton_class.send(:define_method, :included) { }\nend\n",
        ];
        for src in hooked {
            assert!(facts(src.as_bytes()).classes[0].hook, "{src}");
        }
        // A hook whose body cannot touch the class's class methods.
        let inert = [
            "module M\n  def self.included(base); end\nend\n",
            "module M\n  def self.extended(base)\n    Log.info(\"mixed\")\n    self.count = 1\n  end\nend\n",
            "module M\n  class << self\n    def prepended(base)\n      @seen = true\n    end\n  end\nend\n",
            "module M\n  included do\n  end\nend\n",
            "module M\n  included { Log.info(\"mixed\") }\nend\n",
        ];
        for src in inert {
            assert!(!facts(src.as_bytes()).classes[0].hook, "{src}");
        }
        // Instance methods whose names the tree does not spell out.
        for src in [
            "module M\n  %i[limit].each { |m| define_method(m) { 2 } }\nend\n",
            "module M\n  delegate :limit, to: :config\nend\n",
            "module M\n  attr_reader *NAMES\nend\n",
            "module M\n  def method_missing(name, *args); end\nend\n",
        ] {
            assert!(facts(src.as_bytes()).classes[0].opaque, "{src}");
        }
        for src in [
            "module M\n  module_function\n  def limit; end\nend\n",
            "module M\n  autoload :Helper, \"m/helper\"\n  freeze\nend\n",
        ] {
            assert!(!facts(src.as_bytes()).classes[0].opaque, "{src}");
        }
        let plain = "module M\n  include Other\n  def self.helper; end\n  class << self\n    attr_accessor :config\n  end\n  \
                     def limit; end\nend\n";
        let facts = facts(plain.as_bytes());
        let module = &facts.classes[0];
        assert!(!module.hook);
        assert!(!module.opaque);
        assert_eq!(module.defines, ["limit"]);
        assert_eq!(
            module.mixins,
            [mixin(plain, "include Other", Mix::Include, Some("Other"))]
        );
    }

    #[test]
    fn class_methods_placed_outside_the_class_body() {
        let src = "class A\n  def self.x; end\n  def (Api::A).y; end\n  private_class_method :x, def self.z; end\n  \
                   A.extend M\n  [1].each do\n    def self.w; end\n    class << self\n    end\n  end\nend\n\
                   def B.limit; end\nclass << C\nend\nD.class_eval { }\n::E.singleton_class.prepend M\nF.new\nG.limit\n\
                   class H\n  class << self\n    def open; end\n    protected\n    def kept; end\n    public\n    def shown; end\n  end\nend\n\
                   class K\n  class << self\n    alias limit other\n  end\nend\nclass L\n  class << self\n    undef limit\n  end\nend\n\
                   module Admin\n  Client.extend M\n  def (x.y).z; end\n  class Web::N\n    Client.extend M\n  end\nend\n";
        let facts = facts(src.as_bytes());
        let at = |needle: &str| Site::Decl(src.find(needle).unwrap());
        let constant = |outer: &str, spelling: &str| Site::Constant {
            nesting: if outer.is_empty() {
                Vec::new()
            } else {
                vec![outer.to_owned()]
            },
            spelling: spelling.into(),
        };
        let some = |m: &str| Some(m.to_owned());
        assert_eq!(
            facts.unknown,
            [
                (at("class A"), None),
                (at("class A"), some("w")),
                (at("class A"), some("x")),
                (at("class A"), some("z")),
                (at("class H"), some("kept")),
                (at("class K"), None),
                (at("class L"), None),
                (constant("", "::E"), None),
                (constant("", "B"), some("limit")),
                (constant("", "C"), None),
                (constant("", "D"), None),
                (constant("A", "A"), None),
                (constant("A", "Api::A"), some("y")),
                (constant("Admin", "Client"), None),
                (Site::Name("Client".into()), None),
            ]
        );
    }

    #[test]
    fn namespaces_whose_ancestors_may_supply_a_constant() {
        let src = "class A < Base\nend\nclass B\nend\nmodule M\n  include Consts\n  class C\n    prepend P\n  end\nend\n\
                   module N\n  extend Helpers\nend\nmodule O\n  include Consts if ENV[\"X\"]\nend\n\
                   module P\n  [1].each { send(:include, Consts) }\nend\nmodule Q\n  def self.x\n    include Consts\n  end\nend\n\
                   Q.include Consts\nApi::R.send(:prepend, Consts)\nS.extend Helpers\n";
        let facts = facts(src.as_bytes());
        let ancestored: Vec<_> = facts
            .classes
            .iter()
            .filter(|c| c.ancestored)
            .filter_map(|c| c.path.as_deref())
            .collect();
        assert_eq!(ancestored, ["A", "M", "M::C", "O", "P"]);
        let constant = |spelling: &str| Site::Constant {
            nesting: Vec::new(),
            spelling: spelling.into(),
        };
        assert_eq!(facts.mixed, [constant("Api::R"), constant("Q")]);
        let src = "Api.class_eval { include Consts }\nWeb.const_set(:Base, Class.new)\nOps.extend Helpers\n";
        assert_eq!(
            super::facts(src.as_bytes()).mixed,
            [constant("Api"), constant("Web")]
        );
    }

    #[test]
    fn a_compact_name_opens_only_its_declaration() {
        let src = "class Api::Outer\n  class Client < Base\n  end\n  def Client.limit; end\nend\n";
        let facts = facts(src.as_bytes());
        let client = class(&facts, src, "class Client");
        assert_eq!(client.path.as_deref(), Some("Api::Outer::Client"));
        assert_eq!(client.nesting, Some(vec!["Api::Outer".to_owned()]));
        assert_eq!(
            facts.unknown,
            [(
                Site::Constant {
                    nesting: vec!["Api::Outer".to_owned()],
                    spelling: "Client".into()
                },
                Some("limit".to_owned())
            )]
        );
    }

    #[test]
    fn calls_on_a_class_constant_that_name_a_method() {
        let src = "class Other\n  Other.class_attribute :limit\n  [1].each { def class; end }\nend\nOther.cattr_reader \"size\"\nOther.new\n";
        let facts = facts(src.as_bytes());
        let constant = |nesting: &[&str], m: &str| {
            (
                Site::Constant {
                    nesting: nesting.iter().map(|n| n.to_string()).collect(),
                    spelling: "Other".into(),
                },
                Some(m.to_owned()),
            )
        };
        assert_eq!(
            facts.unknown,
            [constant(&[], "size"), constant(&["Other"], "limit")]
        );
        assert!(facts.classes[0].defines_class);
    }

    #[test]
    fn a_constant_assignment_is_a_namespace_entry() {
        let src = "module Web\n  Base = Class.new\nend\nTop = 1\nOps::Base = 2\n";
        assert_eq!(
            facts(src.as_bytes()).namespaces,
            ["Ops::Base", "Top", "Web", "Web::Base"]
        );
    }

    #[test]
    fn a_tree_with_errors_yields_only_its_constants() {
        let src = "class A\n  def self.x; end\n  def y\n    Api::B.new\n  end\n  def (\nend\n";
        let facts = facts(src.as_bytes());
        let name = |n: &str| (Site::Name(n.into()), None);
        assert_eq!(facts.unknown, [name("A"), name("Api"), name("B")]);
        assert_eq!(
            Facts {
                unknown: Vec::new(),
                ..facts
            },
            Facts::default()
        );
    }
}
