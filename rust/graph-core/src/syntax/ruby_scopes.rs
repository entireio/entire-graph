//! Ruby class-method facts read from the syntax tree: which declarations
//! define a class method, what each class inherits, and which instance
//! methods call a class method through `self.class.<name>`. Offsets are
//! declaration node starts, matching the symbols' source start bytes.
use super::*;
use std::rc::Rc;

#[derive(Debug, PartialEq)]
pub(crate) struct Class {
    /// Start byte of the `class` declaration.
    pub(crate) start: usize,
    /// The declared name without its scope, `Base` for `class Api::Base`.
    pub(crate) name: String,
    /// Lexical path, `Api::Base` for `class Base` inside `module Api`.
    /// Unknown for a compact name such as `class Api::Base` inside another
    /// module, where `Api` may be nested or top level.
    pub(crate) path: Option<String>,
    /// Path of the namespace the declaration is written in, where its
    /// superclass constant is looked up.
    pub(crate) outer: String,
    /// The superclass when it is a constant such as `Base` or `Api::Base`.
    pub(crate) superclass: Option<String>,
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Facts {
    pub(crate) classes: Vec<Class>,
    /// Known lexical paths of classes and modules, with their prefixes.
    pub(crate) namespaces: Vec<String>,
    /// Start bytes of method declarations that define a class method:
    /// `def self.x`, `def Name.x` inside `class Name`, and `def x` inside
    /// `class << self`.
    pub(crate) class_methods: Vec<usize>,
    /// Start bytes of classes whose class methods may also come from
    /// elsewhere, after their own: an extended or included module, or a
    /// class-body call that may define one, such as `scope :x`.
    pub(crate) open: Vec<usize>,
    /// Start bytes of classes whose singleton class has a prepended module,
    /// which can override even their own class methods.
    pub(crate) prepended: Vec<usize>,
    /// (instance method start byte, method name) for each
    /// `self.class.<name>` call in an instance method declared in a class body.
    pub(crate) class_calls: Vec<(usize, String)>,
    /// (class name without scope, method name) of class methods the tree
    /// cannot place: defined or changed outside the class body or in one of
    /// its blocks, private, or named in a file that does not parse. `None`
    /// stands for every method of that class.
    pub(crate) unknown: Vec<(String, Option<String>)>,
    /// Lexical paths of classes and modules whose ancestors may supply a
    /// constant: a class with a superclass, or a body that includes or
    /// prepends a module.
    pub(crate) ancestored: Vec<String>,
    /// Names, without their scope, of classes and modules a call such as
    /// `Api.include Consts` gives ancestors from outside their body.
    pub(crate) mixed: Vec<String>,
}

#[derive(Clone, Copy)]
enum Scope<'s> {
    /// Directly in a class body: the class start, its name node text and
    /// the name without its scope.
    Class(usize, &'s [u8], &'s [u8]),
    /// Directly in `class << self` of the class starting here.
    Singleton(usize, &'s [u8]),
    /// In a block of a class body, where `self` is usually still the class.
    ClassBlock(usize, &'s [u8]),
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

// The class a receiver names, without its scope: `Client` for `Client`,
// `Api::Client`, `::Client` or `(Api::Client)`.
fn named_class(node: Node, src: &[u8]) -> Option<String> {
    let node = match node.ty() {
        b"parenthesized_statements" => {
            let mut inner = node.children().into_iter();
            let first = inner.next()?;
            inner.next().is_none().then_some(first)?
        }
        _ => node,
    };
    let leaf = match node.ty() {
        b"constant" => node,
        b"scope_resolution" => node.field(b"name")?,
        _ => return None,
    };
    Some(String::from_utf8_lossy(leaf.text(src)).into_owned())
}

// The method names a visibility call such as `private_class_method :x` or
// `private def x` affects; `None` when an argument is not a literal name.
fn visibility_names(call: Node, src: &[u8]) -> Vec<Option<String>> {
    let Some(arguments) = call.field(b"arguments") else {
        return Vec::new();
    };
    arguments
        .children()
        .into_iter()
        .map(|a| match a.ty() {
            b"simple_symbol" => Some(
                String::from_utf8_lossy(a.text(src))
                    .trim_start_matches(':')
                    .to_owned(),
            ),
            b"method" | b"singleton_method" => a
                .field(b"name")
                .map(|n| String::from_utf8_lossy(n.text(src)).into_owned()),
            _ => None,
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
                && receiver.field(b"arguments").is_none()
        }
        _ => false,
    };
    named.then(|| call.field(b"method").map_or(&b""[..], |m| m.text(src)))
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
/// since it may reopen that class.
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
                out.unknown
                    .push((String::from_utf8_lossy(n.text(src)).into_owned(), None));
            }
            stack.extend(n.children());
        }
        out.unknown.sort_unstable();
        out.unknown.dedup();
        return out;
    }
    // The flag marks the target of an assignment, which calls the setter.
    // Each entry also carries the enclosing class and module path, if known.
    let mut stack = vec![(root, Scope::Other, false, Some(Rc::<str>::from("")))];
    while let Some((n, scope, assigned, path)) = stack.pop() {
        let mut inner = scope;
        let mut rebound = None;
        let mut inner_path = path.clone();
        if matches!(n.ty(), b"class" | b"module") {
            let name = n.field(b"name");
            let text = String::from_utf8_lossy(name.map_or(&b""[..], |name| name.text(src)));
            let compact = name.is_some_and(|name| name.ty() == b"scope_resolution");
            inner_path = match (text.strip_prefix("::"), path.as_deref()) {
                (Some(absolute), _) => Some(absolute.into()),
                (None, Some("")) => Some(text.as_ref().into()),
                (None, Some(outer)) if !compact => Some(format!("{outer}::{text}").into()),
                _ => None,
            };
            // `class Top::H` also shows that `Top` exists.
            let mut known = inner_path.as_deref();
            while let Some(namespace) = known {
                out.namespaces.push(namespace.to_owned());
                known = namespace.rsplit_once("::").map(|(parent, _)| parent);
            }
            if let Some(namespace) = inner_path.as_deref() {
                if n.field(b"superclass").is_some() || mixes_in(n, src) {
                    out.ancestored.push(namespace.to_owned());
                }
            }
        }
        match n.ty() {
            b"class" => {
                // `class A < Struct.new(:x)` names no class to look up.
                let superclass = n
                    .field(b"superclass")
                    .and_then(|s| s.children().into_iter().next())
                    .filter(|s| matches!(s.ty(), b"constant" | b"scope_resolution"))
                    .map(|s| String::from_utf8_lossy(s.text(src)).into_owned());
                let leaf = n
                    .field(b"name")
                    .map(|name| name.field(b"name").unwrap_or(name))
                    .map_or(&b""[..], |name| name.text(src));
                out.classes.push(Class {
                    start: n.start(),
                    name: String::from_utf8_lossy(leaf).into_owned(),
                    path: inner_path.as_deref().map(str::to_owned),
                    outer: path.as_deref().unwrap_or_default().to_owned(),
                    superclass,
                });
                let name = n.field(b"name").map_or(&b""[..], |name| name.text(src));
                inner = Scope::Class(n.start(), name, leaf);
            }
            b"module" => inner = Scope::Other,
            b"singleton_class" => {
                let value = n.field(b"value");
                let on_self = value.is_some_and(|v| v.ty() == b"self");
                inner = match scope {
                    Scope::Class(class, _, leaf) if on_self => {
                        let class_name = String::from_utf8_lossy(leaf);
                        for name in hidden_in_singleton(n, src) {
                            out.unknown
                                .push((class_name.clone().into_owned(), Some(name)));
                        }
                        Scope::Singleton(class, leaf)
                    }
                    Scope::ClassBlock(_, leaf) if on_self => {
                        out.unknown
                            .push((String::from_utf8_lossy(leaf).into_owned(), None));
                        Scope::Other
                    }
                    // `class << Client` opens that class from outside.
                    _ => {
                        if let Some(class) = value.and_then(|v| named_class(v, src)) {
                            out.unknown.push((class, None));
                        }
                        Scope::Other
                    }
                }
            }
            b"method" => {
                inner = match scope {
                    Scope::Class(..) => Scope::Instance(n.start()),
                    Scope::Singleton(..) => {
                        out.class_methods.push(n.start());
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
                    Scope::Class(_, name, _)
                        if on_self || object.is_some_and(|o| o.text(src) == name) =>
                    {
                        out.class_methods.push(n.start())
                    }
                    Scope::ClassBlock(_, leaf) if on_self => out
                        .unknown
                        .push((String::from_utf8_lossy(leaf).into_owned(), method)),
                    // `def Client.limit` elsewhere replaces that class method.
                    _ => {
                        if let Some(class) = object.and_then(|o| named_class(o, src)) {
                            out.unknown.push((class, method));
                        }
                    }
                }
                inner = Scope::Other;
            }
            // A definition in a block of a class body may belong to another
            // receiver, such as a class built by a library call, but a call
            // there usually still runs on the class.
            b"block" | b"do_block" => {
                if let Scope::Class(class, _, leaf)
                | Scope::Singleton(class, leaf)
                | Scope::ClassBlock(class, leaf) = scope
                {
                    // In `class << self` a block's self is the singleton
                    // class, where any definition is a class method.
                    if matches!(scope, Scope::Singleton(..)) {
                        out.unknown
                            .push((String::from_utf8_lossy(leaf).into_owned(), None));
                    }
                    inner = Scope::ClassBlock(class, leaf)
                }
            }
            b"assignment" | b"operator_assignment" => {
                // `Base = Class.new` inside `module Web` is the constant
                // `Web::Base`, which lexical lookup finds first; so is
                // `Web::Base = ...` at the top level.
                if let (Some(left), Some(namespace)) = (n.field(b"left"), path.as_deref()) {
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
                    stack.push((left, scope, true, path.clone()));
                    for child in n.children() {
                        if child.start() != left.start() || child.end() != left.end() {
                            stack.push((child, scope, false, path.clone()));
                        }
                    }
                    continue;
                }
            }
            // `alias` and `undef` in `class << self` replace or remove a class method.
            b"alias" | b"undef" => {
                if let Scope::Singleton(_, leaf) = scope {
                    out.unknown
                        .push((String::from_utf8_lossy(leaf).into_owned(), None));
                }
            }
            b"call" => {
                let method = n.field(b"method").map_or(&b""[..], |m| m.text(src));
                if MUTATORS.contains(&method) {
                    if let Some(class) = n.field(b"receiver").and_then(|r| named_class(r, src)) {
                        // Anything but `extend` can give the namespace a
                        // constant, through a block too.
                        if method != b"extend" && method != b"singleton_class" {
                            out.mixed.push(class.clone());
                        }
                        out.unknown.push((class, None));
                    }
                }
                match scope {
                    Scope::Instance(method) if !assigned => {
                        if let Some(name) = class_call_name(n, src) {
                            out.class_calls
                                .push((method, String::from_utf8_lossy(name).into_owned()));
                        }
                    }
                    Scope::Class(class, _, leaf) | Scope::ClassBlock(class, leaf) => {
                        let class_name = || String::from_utf8_lossy(leaf).into_owned();
                        if let Some(method) = singleton_class_call(n, src) {
                            match method {
                                b"prepend" => out.prepended.push(class),
                                b"include" | b"extend" => out.open.push(class),
                                _ => out.unknown.push((class_name(), None)),
                            }
                        } else if let Some(method) = self_call(n, src) {
                            if matches!(method, b"private_class_method" | b"public_class_method") {
                                for name in visibility_names(n, src) {
                                    out.unknown.push((class_name(), name));
                                }
                            } else if REDEFINES.contains(&method) {
                                out.unknown.push((class_name(), None));
                            } else if !PLAIN.contains(&method) {
                                out.open.push(class)
                            }
                        }
                    }
                    // In `class << self` a call runs on the singleton class,
                    // where most can define a class method directly.
                    Scope::Singleton(class, leaf) => match self_call(n, src) {
                        Some(b"prepend") => out.prepended.push(class),
                        Some(b"include" | b"extend") => out.open.push(class),
                        // `attr_accessor :x` defines only the class methods it names.
                        Some(
                            b"private" | b"public" | b"protected" | b"attr" | b"attr_reader"
                            | b"attr_writer" | b"attr_accessor",
                        ) => {
                            for name in visibility_names(n, src) {
                                out.unknown
                                    .push((String::from_utf8_lossy(leaf).into_owned(), name));
                            }
                        }
                        None => {}
                        Some(_) => out
                            .unknown
                            .push((String::from_utf8_lossy(leaf).into_owned(), None)),
                    },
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
            stack.push((child, scope, targets, inner_path.clone()));
        }
    }
    out.classes.sort_unstable_by_key(|c| c.start);
    out.namespaces.sort_unstable();
    out.namespaces.dedup();
    out.class_methods.sort_unstable();
    for starts in [&mut out.open, &mut out.prepended] {
        starts.sort_unstable();
        starts.dedup();
    }
    out.class_calls.sort_unstable();
    out.class_calls.dedup();
    out.unknown.sort_unstable();
    out.unknown.dedup();
    for names in [&mut out.ancestored, &mut out.mixed] {
        names.sort_unstable();
        names.dedup();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(src: &str, needles: &[&str]) -> Vec<usize> {
        needles.iter().map(|n| src.find(n).unwrap()).collect()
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
            [Class {
                start: src.find("class Client").unwrap(),
                name: "Client".into(),
                path: Some("Client".into()),
                outer: String::new(),
                superclass: None,
            }]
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
                   module Api\n  class D\n    class E < ::Base\n    end\n  end\n  class Web::G\n  end\nend\n\
                   class ::F\nend\nclass Top::H\nend\n";
        let class =
            |needle: &str, path: Option<&str>, outer: &str, superclass: Option<&str>| Class {
                start: src.find(needle).unwrap(),
                name: needle.rsplit([' ', ':']).next().unwrap().into(),
                path: path.map(str::to_owned),
                outer: outer.into(),
                superclass: superclass.map(str::to_owned),
            };
        let facts = facts(src.as_bytes());
        assert_eq!(
            facts.classes,
            [
                class("class A", Some("A"), "", Some("Base")),
                class("class B", Some("B"), "", Some("Api::Base")),
                class("class C", Some("C"), "", None),
                class("class D", Some("Api::D"), "Api", None),
                class("class E", Some("Api::D::E"), "Api::D", Some("::Base")),
                class("class Web::G", None, "Api", None),
                class("class ::F", Some("F"), "", None),
                class("class Top::H", Some("Top::H"), "", None),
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
    fn open_and_prepended_singletons() {
        let src = "class A\n  extend Helpers\nend\nclass B\n  class << self\n    include Helpers\n  end\nend\n\
                   class C\n  def self.x; end\n  attr_reader :y\n  private\n  def z; end\nend\n\
                   class D\n  include Concern\nend\nclass E\n  scope :active, -> { all }\nend\n\
                   class F\n  class << self\n    prepend Wrapper\n  end\nend\nclass G\n  singleton_class.prepend Wrapper\nend\n\
                   class H\n  singleton_class.class_eval { def made; end }\nend\n\
                   class I\n  class << self\n    attr_accessor :limit\n    private def hidden; end\n  end\nend\n\
                   class J\n  items.each { extend Helpers }\nend\n";
        let facts = facts(src.as_bytes());
        assert_eq!(
            facts.open,
            starts(
                src,
                &["class A", "class B", "class D", "class E", "class J"]
            )
        );
        assert_eq!(facts.prepended, starts(src, &["class F", "class G"]));
        assert_eq!(
            facts.unknown,
            [
                ("H".to_owned(), None),
                ("I".to_owned(), Some("hidden".to_owned())),
                ("I".to_owned(), Some("limit".to_owned())),
            ]
        );
    }

    #[test]
    fn class_methods_placed_outside_the_class_body() {
        let src = "class A\n  def self.x; end\n  def (Api::A).y; end\n  private_class_method :x, def self.z; end\n  \
                   A.extend M\n  [1].each do\n    def self.w; end\n    class << self\n    end\n  end\nend\n\
                   def B.limit; end\nclass << C\nend\nD.class_eval { }\n::E.singleton_class.prepend M\nF.new\nG.limit\n\
                   class H\n  class << self\n    def open; end\n    protected\n    def kept; end\n    public\n    def shown; end\n  end\nend\n\
                   class K\n  class << self\n    alias limit other\n  end\nend\nclass L\n  class << self\n    undef limit\n  end\nend\n";
        let facts = facts(src.as_bytes());
        let some = |c: &str, m: &str| (c.to_owned(), Some(m.to_owned()));
        let all = |c: &str| (c.to_owned(), None);
        assert_eq!(
            facts.unknown,
            [
                all("A"),
                some("A", "w"),
                some("A", "x"),
                some("A", "y"),
                some("A", "z"),
                some("B", "limit"),
                all("C"),
                all("D"),
                all("E"),
                some("H", "kept"),
                all("K"),
                all("L"),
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
        assert_eq!(facts.ancestored, ["A", "M", "M::C", "O", "P"]);
        assert_eq!(facts.mixed, ["Q", "R"]);
        let src = "Api.class_eval { include Consts }\nWeb.const_set(:Base, Class.new)\nOps.extend Helpers\n";
        assert_eq!(super::facts(src.as_bytes()).mixed, ["Api", "Web"]);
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
        assert_eq!(
            facts.unknown,
            [
                ("A".to_owned(), None),
                ("Api".to_owned(), None),
                ("B".to_owned(), None)
            ]
        );
        assert_eq!(
            Facts {
                unknown: Vec::new(),
                ..facts
            },
            Facts::default()
        );
    }
}
