//! The calls of a TypeScript, JavaScript or Python file and what the syntax
//! tree tells of the values they are made on: each name's bindings with the
//! scope they are in force in, class members, declared types, and the
//! expressions values come from. Nothing here is resolved across files or
//! guessed: whatever a file does not say is `Unknown` or `Opaque`, and
//! `edges::full_calls::receivers::values` evaluates these facts to types.
use super::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

mod js;
mod python;

pub(crate) type Id = usize;

// Nesting a walk follows before it leaves the rest of a tree unread. The
// walks recurse, so this bounds the stack a deeply nested file can take.
const DEPTH: usize = 220;

/// An expression, by where its value comes from.
#[derive(Debug)]
pub(crate) enum Expr {
    Unknown,
    /// `null`, `undefined` or `None`.
    Nothing,
    Text,
    /// A number, boolean or other literal without methods worth naming.
    Plain,
    Name {
        name: String,
        scope: Id,
        at: usize,
    },
    /// An instance of the class around it.
    This(Id),
    /// The class itself: `this` in a static member, `cls`.
    Class(Id),
    Super {
        class: Id,
        is_static: bool,
    },
    Member(Id, String),
    Call {
        callee: Id,
        args: Vec<Id>,
    },
    New {
        callee: Id,
        type_args: Vec<Id>,
    },
    /// `x[i]`, with a literal position when one is written.
    Index(Id, Option<usize>),
    /// A slice, which holds what the sliced value holds.
    Slice(Id),
    /// What iterating a value yields.
    Each(Id),
    /// One position of an unpacked value.
    Item(Id, usize),
    Await(Id),
    /// What `with value as name` binds.
    Enter(Id),
    /// An instance of the class (or of one of a tuple of classes) named.
    Instance(Id),
    OneOf(Vec<Id>),
    List(Vec<Id>),
    Tuple(Vec<Id>),
    Dict(Vec<(Id, Id)>),
    Function(Id),
    Typed(Id),
    /// Parameter `param` of a function written as argument `arg` of a call.
    /// `arg` is `KEY` for Python's `key=`.
    Argument {
        callee: Id,
        first: Option<Id>,
        arg: usize,
        param: usize,
    },
    /// Parameter `param` of a function written where a type is declared.
    Declared {
        ty: Id,
        param: usize,
    },
}

pub(crate) const KEY: usize = usize::MAX;

/// A declared type.
#[derive(Debug)]
pub(crate) enum Type {
    Unknown,
    Nothing,
    Text,
    Plain,
    Named {
        path: String,
        args: Vec<Id>,
        scope: Id,
    },
    List(Id),
    Tuple(Vec<Id>),
    Union(Vec<Id>),
    Function {
        params: Vec<Id>,
        result: Id,
    },
    /// TypeScript's `this`.
    This,
    Object(Id),
    /// TypeScript's `typeof value`.
    Value(Id),
}

#[derive(Debug)]
pub(crate) enum Value {
    Function(Id),
    Class(Id),
    /// No member for the module itself.
    Import {
        module: String,
        member: Option<String>,
    },
    Typed(Id),
    Init(Id),
    Opaque,
}

/// One write of a name.
#[derive(Debug)]
pub(crate) struct Binding {
    /// From here the write is in force, inside `block`.
    pub(crate) at: usize,
    pub(crate) block: Range<usize>,
    /// Made by a function other than the one that declares the name, so
    /// when it runs is not known.
    pub(crate) remote: bool,
    /// Not a write: a type test that holds throughout `block`.
    pub(crate) narrows: bool,
    pub(crate) value: Value,
}

#[derive(Debug)]
pub(crate) enum TypeDeclaration {
    Class(Id),
    Alias(Id),
    /// A type parameter with its declared bound.
    Parameter(Option<Id>),
}

#[derive(Default)]
pub(crate) struct Scope {
    pub(crate) parent: Option<Id>,
    /// The scope of the function (or module) this scope runs in.
    pub(crate) function: Id,
    /// A Python class body, whose names its methods do not see.
    pub(crate) class_body: bool,
    pub(crate) values: HashMap<String, Vec<Binding>>,
    pub(crate) types: HashMap<String, Vec<TypeDeclaration>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ClassKind {
    Class,
    Interface,
    /// An object literal or an object type.
    Object,
}

pub(crate) struct Class {
    pub(crate) name: String,
    pub(crate) name_at: usize,
    pub(crate) kind: ClassKind,
    pub(crate) bases: Vec<Base>,
    pub(crate) members: HashMap<String, Vec<Member>>,
}

pub(crate) enum Base {
    Value(Id),
    Type(Id),
}

pub(crate) struct Member {
    pub(crate) is_static: bool,
    pub(crate) origin: Origin,
    pub(crate) value: Value,
}

/// Where a member is declared, which decides what hides it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// In the class body.
    Body,
    /// A JavaScript class field, which each instance gets as its own and
    /// which so hides a subclass's method or accessor.
    Field,
    /// Assigned in Python's `__init__`, which a subclass can replace.
    Initializer,
    /// Assigned in another Python method, which may not have run.
    Method,
}

#[derive(Default)]
pub(crate) struct Function {
    pub(crate) name: String,
    pub(crate) name_at: usize,
    pub(crate) params: Vec<Option<Id>>,
    pub(crate) result: Option<Id>,
    pub(crate) returns: Vec<Id>,
    pub(crate) class: Option<Id>,
    pub(crate) is_async: bool,
    pub(crate) generator: bool,
    /// Read, not called: a getter or a `@property`.
    pub(crate) property: bool,
    pub(crate) context_manager: bool,
    pub(crate) bodyless: bool,
    /// A decorator may replace what a call returns.
    pub(crate) decorated: bool,
    /// Calls the `__init__` of another class.
    pub(crate) initializes: bool,
}

pub(crate) struct Call {
    pub(crate) name: Range<usize>,
    pub(crate) callee: Id,
    /// The call constructs a class: `new X()`, or any Python call.
    pub(crate) constructs: bool,
}

#[derive(Default)]
pub(crate) struct Facts {
    pub(crate) exprs: Vec<Expr>,
    pub(crate) types: Vec<Type>,
    /// The module's scope is the first.
    pub(crate) scopes: Vec<Scope>,
    pub(crate) classes: Vec<Class>,
    pub(crate) functions: Vec<Function>,
    pub(crate) calls: Vec<Call>,
    /// Members assigned through a receiver other than `this` or `self`.
    pub(crate) written: HashSet<String>,
    /// Names an `instanceof` or `isinstance` narrows: the range of the
    /// function that tests them and the class tested for.
    pub(crate) narrowed: HashMap<String, Vec<(Range<usize>, Id)>>,
    pub(crate) loops: Vec<Range<usize>>,
    /// The names an ES module exports under their own name; None for a
    /// file that is not one.
    pub(crate) exports: Option<HashSet<String>>,
    /// Where a Python module's star imports end.
    pub(crate) stars: Vec<usize>,
    /// The parts of a Python definition that run outside it, its decorators
    /// and what comes before its body, each with where its name is.
    pub(crate) headers: Vec<(Range<usize>, usize)>,
    /// The decorators of a Python class, with where its name is.
    pub(crate) class_decorators: Vec<(Range<usize>, usize)>,
}

/// The language's facts, or None for another language or a file that does
/// not parse within `timeout_us`.
pub(crate) fn facts(file: &File, timeout_us: Option<u64>) -> Option<Facts> {
    let src = std::str::from_utf8(&file.content).ok()?;
    match file.language.as_str() {
        "TypeScript" | "JavaScript" => {
            let typed = file.language == "TypeScript";
            let tree = local_bindings::tree(file, timeout_us)?;
            Some(js::read(unsafe { ts_tree_root_node(tree.0) }, src, typed))
        }
        "Python" => {
            let tree = local_bindings::python_tree(file, timeout_us)?;
            Some(python::read(unsafe { ts_tree_root_node(tree.0) }, src))
        }
        _ => None,
    }
}

/// Where a node is read from.
#[derive(Clone, Copy)]
struct At {
    scope: Id,
    /// The class `this` or `self` names, and whether it names the class
    /// itself.
    this: Option<(Id, bool)>,
    function: Option<Id>,
    /// The innermost statement block, which a write in it is in force in.
    block: (usize, usize),
    /// The function around, which a type test narrows a name in.
    body: (usize, usize),
    depth: usize,
}

impl At {
    fn module(end: usize) -> Self {
        Self {
            scope: 0,
            this: None,
            function: None,
            block: (0, end),
            body: (0, end),
            depth: 0,
        }
    }
}

// An assignment to a name declared in this or an outer scope, kept until
// every declaration is known.
struct Write {
    name: String,
    scope: Id,
    binding: Binding,
}

// `name instanceof class`, by where the test starts.
type Tests = HashMap<usize, (String, Id)>;

struct Reader<'s> {
    src: &'s str,
    /// TypeScript, where an untyped parameter's default gives its type.
    typed: bool,
    facts: Facts,
    writes: Vec<Write>,
    tests: Tests,
    /// Names a Python function declares `global` or `nonlocal`, with the
    /// scope their search starts in.
    freed: HashMap<(Id, String), Id>,
}

impl<'s> Reader<'s> {
    fn new(src: &'s str, typed: bool) -> Self {
        let mut reader = Self {
            src,
            typed,
            facts: Facts::default(),
            writes: Vec::new(),
            tests: Tests::new(),
            freed: HashMap::new(),
        };
        reader.facts.scopes.push(Scope::default());
        reader
    }

    fn text(&self, n: Node) -> &'s str {
        self.src.get(n.start()..n.end()).unwrap_or_default()
    }

    fn add(&mut self, e: Expr) -> Id {
        self.facts.exprs.push(e);
        self.facts.exprs.len() - 1
    }

    fn ty(&mut self, t: Type) -> Id {
        self.facts.types.push(t);
        self.facts.types.len() - 1
    }

    fn class(&mut self, name: &str, name_at: usize, kind: ClassKind) -> Id {
        self.facts.classes.push(Class {
            name: name.to_owned(),
            name_at,
            kind,
            bases: Vec::new(),
            members: HashMap::new(),
        });
        self.facts.classes.len() - 1
    }

    fn member(&mut self, class: Id, name: &str, is_static: bool, value: Value) {
        self.member_from(Origin::Body, class, name, is_static, value);
    }

    fn member_from(
        &mut self,
        origin: Origin,
        class: Id,
        name: &str,
        is_static: bool,
        value: Value,
    ) {
        self.facts.classes[class]
            .members
            .entry(name.to_owned())
            .or_default()
            .push(Member {
                is_static,
                origin,
                value,
            });
    }

    fn scope(&mut self, parent: Id, function: bool, class_body: bool) -> Id {
        let id = self.facts.scopes.len();
        self.facts.scopes.push(Scope {
            parent: Some(parent),
            function: if function {
                id
            } else {
                self.facts.scopes[parent].function
            },
            class_body,
            ..Scope::default()
        });
        id
    }

    fn bind(&mut self, scope: Id, name: &str, at: usize, block: (usize, usize), value: Value) {
        self.facts.scopes[scope]
            .values
            .entry(name.to_owned())
            .or_default()
            .push(Binding {
                at,
                block: block.0..block.1,
                remote: false,
                narrows: false,
                value,
            });
    }

    fn write(&mut self, scope: Id, name: &str, at: usize, block: (usize, usize), value: Value) {
        self.writes.push(Write {
            name: name.to_owned(),
            scope,
            binding: Binding {
                at,
                block: block.0..block.1,
                remote: false,
                narrows: false,
                value,
            },
        });
    }

    fn call(&mut self, name: Node, callee: Id, constructs: bool) {
        self.facts.calls.push(Call {
            name: name.start()..name.end(),
            callee,
            constructs,
        });
    }

    /// Record a test of the value `name` last names for `class`. Only a
    /// test of a variable of that name also types it where the test holds.
    fn narrow(&mut self, name: &str, variable: Option<usize>, at: At, class: Id) {
        self.facts
            .narrowed
            .entry(name.to_owned())
            .or_default()
            .push((at.body.0..at.body.1, class));
        if let Some(start) = variable {
            self.tests.insert(start, (name.to_owned(), class));
        }
    }

    /// The test that starts at `start` holds inside `block`.
    fn holds(&mut self, start: usize, at: At, block: (usize, usize)) {
        if let Some((name, class)) = self.tests.get(&start).cloned() {
            let value = Value::Init(self.add(Expr::Instance(class)));
            self.writes.push(Write {
                name,
                scope: at.scope,
                binding: Binding {
                    at: block.0,
                    block: block.0..block.1,
                    remote: false,
                    narrows: true,
                    value,
                },
            });
        }
    }

    // Give each write to the scope that declares its name. One to a name no
    // scope declares writes a global of unknown use.
    fn finish(mut self) -> Facts {
        for mut write in self.writes {
            let writer = self.facts.scopes[write.scope].function;
            let mut scope = Some(write.scope);
            while let Some(id) = scope {
                let at = &mut self.facts.scopes[id];
                if let Some(bindings) = at.values.get_mut(&write.name) {
                    write.binding.remote |= at.function != writer && !write.binding.narrows;
                    bindings.push(write.binding);
                    break;
                }
                scope = at.parent;
            }
        }
        let functions = &self.facts.functions;
        // Overload signatures give way to the implementation they describe.
        let overload = |v: &Value| matches!(v, Value::Function(f) if functions[*f].bodyless);
        let implemented = |v: &Value| matches!(v, Value::Function(f) if !functions[*f].bodyless);
        for bindings in self
            .facts
            .scopes
            .iter_mut()
            .flat_map(|s| s.values.values_mut())
        {
            if bindings.iter().any(|b| implemented(&b.value)) {
                bindings.retain(|b| !overload(&b.value));
            }
            bindings.sort_by_key(|b| b.at);
        }
        for members in self
            .facts
            .classes
            .iter_mut()
            .flat_map(|c| c.members.values_mut())
        {
            if members.iter().any(|m| implemented(&m.value)) {
                members.retain(|m| !overload(&m.value));
            }
        }
        self.facts
    }
}
