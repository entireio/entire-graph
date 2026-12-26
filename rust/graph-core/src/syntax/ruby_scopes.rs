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
}

#[derive(Clone, Copy)]
enum Scope<'s> {
    /// Directly in a class body: the class start and its name node text.
    Class(usize, &'s [u8]),
    /// Directly in `class << self` of the class starting here.
    Singleton(usize),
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
    b"private_class_method",
    b"public_class_method",
    b"require",
    b"require_relative",
];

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

/// A file that does not parse cleanly yields no facts, so no edge depends
/// on a recovered tree.
pub(crate) fn facts(src: &[u8]) -> Facts {
    let mut out = Facts::default();
    let mut parser = Parser::new(unsafe { tree_sitter_ruby() });
    let Some(tree) = parser.parse(src) else {
        return out;
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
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
                inner = Scope::Class(n.start(), name);
            }
            b"module" => inner = Scope::Other,
            b"singleton_class" => {
                inner = match scope {
                    Scope::Class(class, _)
                        if n.field(b"value").is_some_and(|v| v.ty() == b"self") =>
                    {
                        Scope::Singleton(class)
                    }
                    _ => Scope::Other,
                }
            }
            b"method" => {
                inner = match scope {
                    Scope::Class(..) => Scope::Instance(n.start()),
                    Scope::Singleton(_) => {
                        out.class_methods.push(n.start());
                        Scope::Other
                    }
                    _ => Scope::Other,
                }
            }
            b"singleton_method" => {
                if let Scope::Class(_, name) = scope {
                    // Inside `class Name` (also nested in a module), `Name`
                    // resolves to the class itself first.
                    let object = n.field(b"object");
                    if object.is_some_and(|o| o.ty() == b"self" || o.text(src) == name) {
                        out.class_methods.push(n.start());
                    }
                }
                inner = Scope::Other;
            }
            // A definition in a block of a class body may belong to another
            // receiver, such as a class built by a library call.
            b"block" | b"do_block" if matches!(scope, Scope::Class(..) | Scope::Singleton(_)) => {
                inner = Scope::Other
            }
            b"assignment" | b"operator_assignment" => {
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
            b"call" => {
                match scope {
                    Scope::Instance(method) if !assigned => {
                        if let Some(name) = class_call_name(n, src) {
                            out.class_calls
                                .push((method, String::from_utf8_lossy(name).into_owned()));
                        }
                    }
                    Scope::Class(class, _) => {
                        if let Some(method) = singleton_class_call(n, src) {
                            if method == b"prepend" {
                                out.prepended.push(class)
                            } else {
                                out.open.push(class)
                            }
                        } else if self_call(n, src).is_some_and(|m| !PLAIN.contains(&m)) {
                            out.open.push(class)
                        }
                    }
                    Scope::Singleton(class) => match self_call(n, src) {
                        Some(b"prepend") => out.prepended.push(class),
                        Some(b"private" | b"public" | b"protected") | None => {}
                        Some(_) => out.open.push(class),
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
                   class I\n  class << self\n    attr_accessor :limit\n    private def hidden; end\n  end\nend\n";
        let facts = facts(src.as_bytes());
        assert_eq!(
            facts.open,
            starts(
                src,
                &["class A", "class B", "class D", "class E", "class H", "class I"]
            )
        );
        assert_eq!(facts.prepended, starts(src, &["class F", "class G"]));
    }

    #[test]
    fn a_tree_with_errors_yields_nothing() {
        let src = "class A\n  def self.x; end\n  def y\n    self.class.x\n  end\n  def (\nend\n";
        assert_eq!(facts(src.as_bytes()), Facts::default());
    }
}
