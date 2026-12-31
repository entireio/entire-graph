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

/// Ranges of a file, indexed by the offsets they contain.
#[derive(Default)]
pub(crate) struct Spans {
    /// By start: the range, its place in the list it was built from, and an
    /// earlier range that can still contain what follows.
    sorted: Vec<(Range<usize>, usize, Option<usize>)>,
}

impl Spans {
    pub(crate) fn new(ranges: impl IntoIterator<Item = Range<usize>>) -> Self {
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
    pub(crate) fn around(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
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

/// An expression, by where its value comes from.
#[derive(Debug)]
pub(crate) enum Expr {
    Unknown,
    /// `null`, `undefined` or `None`.
    Nothing,
    Text,
    /// A JavaScript text in quotes that can be the name of a member.
    Word(Box<str>),
    /// A number, boolean or other literal without methods worth naming.
    Plain,
    Name {
        name: String,
        scope: Id,
        at: usize,
    },
    /// An instance of the class around it.
    This(Id),
    /// A class expression.
    Class(Id),
    /// The class itself: `this` in a static member, `cls`.
    ThisClass(Id),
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
    /// What `with value as name` binds, or `async with` when that is set.
    Enter(Id, bool),
    /// An instance of the class (or of one of a tuple of classes) named.
    Instance(Id),
    OneOf(Vec<Id>),
    /// Python's `left and right`: `left` where it is false.
    And(Id, Id),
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
    /// The names whose value code adds elements to.
    pub(crate) grown: HashMap<String, Added>,
    pub(crate) types: HashMap<String, Vec<TypeDeclaration>>,
}

/// What code adds to a collection: these values, or any where None.
#[derive(Debug, Clone)]
pub(crate) struct Added(pub(crate) Option<Vec<Id>>);

impl Default for Added {
    fn default() -> Self {
        Self(Some(Vec::new()))
    }
}

impl Added {
    /// How many values are told apart.
    const VALUES: usize = 32;

    // Count `value` too. Returns what is new, if anything.
    fn add(&mut self, value: Option<Id>) -> Option<Option<Id>> {
        let values = self.0.as_mut()?;
        match value.filter(|_| values.len() < Self::VALUES) {
            Some(v) if values.contains(&v) => None,
            Some(v) => {
                values.push(v);
                Some(Some(v))
            }
            None => {
                self.0 = None;
                Some(None)
            }
        }
    }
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
    /// Members declared under a name that is not written out.
    pub(crate) computed: Vec<Computed>,
    /// The Python decorators, outermost first.
    pub(crate) decorators: Vec<Id>,
    /// What a Python class names as its metaclass.
    pub(crate) metaclass: Option<Id>,
}

pub(crate) struct Computed {
    pub(crate) is_static: bool,
    pub(crate) origin: Origin,
    /// What gives the name; None for names that code adds in a loop or from
    /// outside, which rarely are those the class itself declares.
    pub(crate) key: Option<Id>,
    /// What the member holds, where code gives it a value.
    pub(crate) value: Option<Id>,
}

impl Class {
    /// Something else can have replaced every member known so far.
    fn replace_members(&mut self) {
        let place = self.computed.len();
        for m in self.members.values_mut() {
            m.push(Member {
                place,
                is_static: false,
                origin: Origin::Body,
                value: Value::Opaque,
            });
        }
    }
}

pub(crate) enum Base {
    Value(Id),
    Type(Id),
}

pub(crate) struct Member {
    /// How many computed members the class declares before it.
    pub(crate) place: usize,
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
    /// A `return` that is not under a condition ends the body.
    pub(crate) always_returns: bool,
    pub(crate) class: Option<Id>,
    pub(crate) is_async: bool,
    pub(crate) generator: bool,
    /// Read, not called: a getter or a `@property`.
    pub(crate) property: bool,
    pub(crate) context_manager: bool,
    pub(crate) bodyless: bool,
    /// A Python method whose first parameter is the class.
    pub(crate) on_class: bool,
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
    /// Where `global` or `nonlocal` sends a name of a function's scope.
    pub(crate) freed: HashMap<(Id, String), Id>,
    pub(crate) classes: Vec<Class>,
    pub(crate) functions: Vec<Function>,
    pub(crate) calls: Vec<Call>,
    /// Members assigned through a receiver other than `this` or `self`, with
    /// those receivers where they are known.
    pub(crate) written: HashMap<String, Vec<Option<Id>>>,
    /// Members, of any object, whose value code adds elements to.
    pub(crate) grown: HashMap<String, Added>,
    /// The class whose private member a read names.
    pub(crate) privates: HashMap<Id, Id>,
    /// Names an `instanceof` or `isinstance` narrows, by the start of the
    /// function that tests them, with the class tested for.
    pub(crate) narrowed: HashMap<(String, usize), Vec<Id>>,
    /// The functions with such a test.
    pub(crate) testing: (Vec<usize>, Spans),
    pub(crate) loops: Vec<Range<usize>>,
    pub(crate) loop_spans: Spans,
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
/// None for a file of another language or not in UTF-8; an error when the
/// parse runs out of `timeout_us`.
pub(crate) fn facts(file: &File, timeout_us: Option<u64>) -> Result<Option<Facts>, TimedOut> {
    let Ok(src) = std::str::from_utf8(&file.content) else {
        return Ok(None);
    };
    Ok(match file.language.as_str() {
        "TypeScript" | "JavaScript" => {
            let typed = file.language == "TypeScript";
            let tree = local_bindings::tree(file, timeout_us).ok_or(TimedOut)?;
            Some(js::read(unsafe { ts_tree_root_node(tree.0) }, src, typed))
        }
        "Python" => {
            let tree = local_bindings::python_tree(file, timeout_us).ok_or(TimedOut)?;
            Some(python::read(unsafe { ts_tree_root_node(tree.0) }, src))
        }
        _ => None,
    })
}

/// A parse ran out of time.
pub(crate) struct TimedOut;

impl Facts {
    /// What `name` holds in the scope that declares it, when one write is
    /// all it gets.
    pub(crate) fn only(&self, name: &str, scope: Id) -> Option<&Value> {
        let mut writes = self.scopes[scope].values.get(name)?.iter();
        let only = writes.by_ref().find(|b| !b.narrows)?;
        writes.all(|b| b.narrows).then_some(&only.value)
    }

    /// The scope whose `name` a use in `scope` reads or writes.
    pub(crate) fn declaring(&self, name: &str, scope: Id) -> Option<Id> {
        let mut next = Some(scope);
        // Two scopes can send a name to each other only in broken code.
        for _ in 0..=self.scopes.len() {
            let id = next?;
            let at = &self.scopes[id];
            let sent = !self.freed.is_empty();
            if let Some(&to) = sent
                .then(|| self.freed.get(&(id, name.to_owned())))
                .flatten()
            {
                next = Some(to);
                // `global` in the module itself.
                if to != id {
                    continue;
                }
            }
            // What runs in a class body's functions and comprehensions does
            // not see its names.
            if (!at.class_body || id == scope) && at.values.contains_key(name) {
                return Some(id);
            }
            next = at.parent;
        }
        None
    }

    /// Whether a declaration visible in `scope` gives `name` another
    /// meaning than the one of the language or of `typing`.
    fn redefined(&self, name: &str, scope: Id) -> bool {
        let declared = self.declaring(name, scope);
        let bindings = declared.and_then(|s| self.scopes[s].values.get(name));
        bindings.is_some_and(|bindings| {
            bindings.iter().any(|b| {
                !b.narrows
                    && !matches!(&b.value, Value::Import { module, .. }
                        if matches!(module.as_str(), "typing" | "typing_extensions" | "builtins"))
            })
        })
    }

    /// The object literals the name `id` reads holds have unknown members.
    fn rekey(&mut self, id: Id, seen: &mut HashSet<(Id, String)>) {
        let Expr::Name { name, scope, .. } = &self.exprs[id] else {
            return;
        };
        if let Some(s) = self.declaring(name, *scope) {
            let bindings = self.scopes[s].values.get(name).into_iter().flatten();
            if !seen.insert((s, name.clone())) {
                return;
            }
            for b in bindings {
                let Value::Init(e) = b.value else { continue };
                let Expr::This(class) = self.exprs[e] else {
                    continue;
                };
                if self.classes[class].kind == ClassKind::Object {
                    self.classes[class].replace_members();
                }
            }
        }
    }

    /// Code gives the class that `id` names, or in JavaScript the prototype
    /// of one, members it does not name.
    fn unnamed(&mut self, id: Id, value: Option<Id>) {
        let (id, is_static) = match &self.exprs[id] {
            Expr::Member(class, name) if name == "prototype" => (*class, false),
            _ => (id, true),
        };
        let mut classes = Vec::new();
        match &self.exprs[id] {
            Expr::ThisClass(class) => classes.push(*class),
            Expr::Name { name, scope, .. } => {
                let declared = self.declaring(name, *scope);
                let bindings = declared.and_then(|s| self.scopes[s].values.get(name));
                for b in bindings.into_iter().flatten() {
                    match b.value {
                        Value::Class(class) => classes.push(class),
                        Value::Init(e) => {
                            if let Expr::Class(class) | Expr::ThisClass(class) = self.exprs[e] {
                                classes.push(class);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        for class in classes {
            let computed = &mut self.classes[class].computed;
            // Past some number, one unknown value stands for all.
            if computed.len() <= Added::VALUES {
                computed.push(Computed {
                    is_static,
                    origin: Origin::Body,
                    key: None,
                    value: value.filter(|_| computed.len() < Added::VALUES),
                });
            }
        }
    }

    /// Mark the names and members `exprs` read as ones code adds elements
    /// to, and those they hold the value or an element of.
    fn grow(&mut self, exprs: Vec<(Id, Option<Id>)>) {
        let mut todo = exprs;
        while let Some((id, value)) = todo.pop() {
            match &self.exprs[id] {
                Expr::Name { name, scope, .. } => {
                    if let Some(s) = self.declaring(name, *scope) {
                        let at = &mut self.scopes[s];
                        let bindings = at.values.get(name).into_iter().flatten();
                        let added = at.grown.entry(name.clone()).or_default();
                        if let Some(value) = added.add(value) {
                            todo.extend(bindings.filter_map(|b| match b.value {
                                Value::Init(e) if !b.narrows => Some((e, value)),
                                _ => None,
                            }));
                        }
                    }
                }
                Expr::Member(object, name) => {
                    self.grown.entry(name.clone()).or_default().add(value);
                    // `xs.get(k)`, whose callee this is, gives an element.
                    todo.push((*object, None));
                }
                Expr::Index(object, _)
                | Expr::Slice(object)
                | Expr::Each(object)
                | Expr::Item(object, _) => todo.push((*object, None)),
                Expr::Call { callee, .. } if matches!(self.exprs[*callee], Expr::Member(..)) => {
                    todo.push((*callee, None));
                }
                Expr::OneOf(ids) => todo.extend(ids.iter().map(|&e| (e, value))),
                Expr::And(left, right) => todo.extend([(*left, value), (*right, value)]),
                _ => {}
            }
        }
    }
}

/// Where a node is read from.
#[derive(Clone, Copy)]
struct At {
    scope: Id,
    /// The class `this` or `self` names, and whether it names the class
    /// itself.
    this: Option<(Id, bool)>,
    /// The type a `this` parameter declares.
    this_type: Option<Id>,
    function: Option<Id>,
    /// The innermost statement block, which a write in it is in force in.
    block: (usize, usize),
    /// The function around, which a type test narrows a name in.
    body: (usize, usize),
    /// In the header of an `async with`.
    entered_async: bool,
    depth: usize,
}

impl At {
    fn module(end: usize) -> Self {
        Self {
            scope: 0,
            this: None,
            this_type: None,
            function: None,
            block: (0, end),
            body: (0, end),
            entered_async: false,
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

// `name instanceof class`, by where the test is.
type Tests = HashMap<(usize, usize), (String, Id)>;

struct Reader<'s> {
    src: &'s str,
    /// TypeScript, where an untyped parameter's default gives its type.
    typed: bool,
    facts: Facts,
    writes: Vec<Write>,
    tests: Tests,
    /// The functions with a type test.
    bodies: HashSet<(usize, usize)>,
    /// What code adds elements to, with the element where it is one value.
    grown: Vec<(Id, Option<Id>)>,
    /// Expressions read as a builtin or a library function of this name,
    /// which a declaration visible in the scope can replace.
    builtins: Vec<(Id, &'static str, Id)>,
    /// Reads of a private member, and the class of each class scope.
    privates: Vec<(Id, Id)>,
    class_scopes: HashMap<Id, Id>,
    /// What code writes members of unknown names to, with their values.
    rekeyed: Vec<(Id, Option<Id>)>,
}

impl<'s> Reader<'s> {
    fn new(src: &'s str, typed: bool) -> Self {
        let mut reader = Self {
            src,
            typed,
            facts: Facts::default(),
            writes: Vec::new(),
            tests: Tests::new(),
            bodies: HashSet::new(),
            grown: Vec::new(),
            builtins: Vec::new(),
            privates: Vec::new(),
            class_scopes: HashMap::new(),
            rekeyed: Vec::new(),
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
            computed: Vec::new(),
            decorators: Vec::new(),
            metaclass: None,
        });
        self.facts.classes.len() - 1
    }

    /// Record that code outside a class writes member `name` of `object`.
    fn rewrite(&mut self, name: String, object: Option<Id>) {
        self.facts.written.entry(name).or_default().push(object);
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
        let class = &mut self.facts.classes[class];
        let place = class.computed.len();
        class
            .members
            .entry(name.to_owned())
            .or_default()
            .push(Member {
                place,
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
    fn narrow(&mut self, name: &str, variable: Option<Node>, at: At, class: Id) {
        self.bodies.insert(at.body);
        self.facts
            .narrowed
            .entry((name.to_owned(), at.body.0))
            .or_default()
            .push(class);
        if let Some(test) = variable {
            self.tests
                .insert((test.start(), test.end()), (name.to_owned(), class));
        }
    }

    /// The type test `test`, when it is one, holds inside `block`.
    fn holds(&mut self, test: Node, at: At, block: (usize, usize)) -> Option<Id> {
        let (name, class) = self.tests.get(&(test.start(), test.end())).cloned()?;
        let tested = self.add(Expr::Instance(class));
        self.writes.push(Write {
            name,
            scope: at.scope,
            binding: Binding {
                at: block.0,
                block: block.0..block.1,
                remote: false,
                narrows: true,
                value: Value::Init(tested),
            },
        });
        Some(tested)
    }

    // Give each write to the scope that declares its name. One to a name no
    // scope declares writes a global of unknown use.
    fn finish(mut self) -> Facts {
        for mut write in self.writes {
            let writer = self.facts.scopes[write.scope].function;
            let Some(id) = self.facts.declaring(&write.name, write.scope) else {
                continue;
            };
            let at = &mut self.facts.scopes[id];
            if let Some(bindings) = at.values.get_mut(&write.name) {
                write.binding.remote |= at.function != writer && !write.binding.narrows;
                bindings.push(write.binding);
            }
        }
        for (id, name, scope) in self.builtins {
            if self.facts.redefined(name, scope) {
                self.facts.exprs[id] = Expr::Unknown;
            }
        }
        for (id, scope) in self.privates {
            let Expr::Member(_, name) = &self.facts.exprs[id] else {
                continue;
            };
            // A private name is that of the nearest class that declares it.
            let mut next = Some(scope);
            while let Some(s) = next {
                let class = self.class_scopes.get(&s);
                if let Some(&class) =
                    class.filter(|&&c| self.facts.classes[c].members.contains_key(name))
                {
                    self.facts.privates.insert(id, class);
                    break;
                }
                next = self.facts.scopes[s].parent;
            }
        }
        self.facts.grow(self.grown);
        let mut rekeyed = HashSet::new();
        for (id, value) in self.rekeyed {
            self.facts.rekey(id, &mut rekeyed);
            self.facts.unnamed(id, value);
        }
        let bodies: Vec<_> = self.bodies.into_iter().collect();
        let spans = Spans::new(bodies.iter().map(|b| b.0..b.1));
        self.facts.testing = (bodies.into_iter().map(|b| b.0).collect(), spans);
        self.facts.loop_spans = Spans::new(self.facts.loops.iter().cloned());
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
