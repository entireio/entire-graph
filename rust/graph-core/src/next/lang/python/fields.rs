//! Attributes of Python classes, read from one syntax tree: which names a
//! class declares as data, what each one holds, and where `receiver.name`
//! is read or written. Everything here is local to the file. Names that
//! lead to another module stay as written, and `edges::python_fields`
//! resolves them against the workspace.
use super::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

// Bounds for hostile input: how deep an expression is read, and how many
// parts the value of one variable may be built from.
const EXPR_DEPTH: usize = 12;
const EXPR_SIZE: usize = 48;
// The most assignments of one name that are compared.
const BINDS: usize = 64;

/// What an expression leads to, before imports are resolved.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    /// A name bound at the top level of the file.
    Name(String),
    /// The explicit bindings and wildcard imports visible at evaluation.
    Captured(String, usize, usize),
    /// A name a function imports: `from module import member`, or the
    /// module itself without a member.
    Import(String, Option<String>),
    /// The class object of the file's class with this index.
    Class(usize),
    /// The builtin root of a metaclass hierarchy.
    BuiltinType,
    /// An instance of the class an annotation names.
    Of(Box<Expr>),
    /// An instance of the class the annotated method runs on, `-> Self`.
    Own,
    /// The attributes a class inherits: `super()` in the class.
    Super(usize),
    Attr(Box<Expr>, String),
    /// An attribute with a private name, `value.__name`, in the code of the
    /// file's class with this index. Only that class can declare it.
    Private(Box<Expr>, usize, String),
    Call(Box<Expr>),
    /// A call to __new__, with the class argument for the default allocator.
    New(Box<Expr>, Box<Expr>),
    /// `Class[T]` as a value: the class, but never an item of a container.
    Generic(Box<Expr>),
    /// A function, by the class of its result.
    Returns(Box<Expr>),
    /// One of several values, which must all lead to the same class.
    Any(Vec<Expr>),
}

impl Expr {
    fn size(&self) -> usize {
        1 + match self {
            Self::Of(e)
            | Self::Attr(e, _)
            | Self::Private(e, ..)
            | Self::Call(e)
            | Self::Generic(e)
            | Self::Returns(e) => e.size(),
            Self::New(function, class) => function.size() + class.size(),
            Self::Any(all) => all.iter().map(Self::size).sum(),
            _ => 0,
        }
    }
    fn instance(self) -> Self {
        Self::Of(Box::new(self))
    }
    fn call(self) -> Self {
        Self::Call(Box::new(self))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Read,
    Write,
}

// A target carries the statement's operation down to its terminal name.
// The receiver of an attribute and the parts of a subscript are expressions.
#[derive(Clone, Copy)]
enum Operation {
    Read,
    Annotate(Node),
    Assign {
        annotation: Option<Node>,
        value: Option<Node>,
    },
    Augment,
    Delete,
}

impl Operation {
    const STORE: Self = Self::Assign {
        annotation: None,
        value: None,
    };

    fn assignment(n: Node) -> Self {
        if is_named(n, b"augmented_assignment") {
            return Self::Augment;
        }
        match (n.field(b"type"), n.field(b"right")) {
            (Some(ty), None) => Self::Annotate(ty),
            (annotation, value) => Self::Assign { annotation, value },
        }
    }

    fn access(self) -> Option<Access> {
        match self {
            Self::Read => Some(Access::Read),
            Self::Annotate(_) => None,
            Self::Assign { .. } | Self::Augment | Self::Delete => Some(Access::Write),
        }
    }

    // Grouping preserves the assigned value. Unpacking assigns individual
    // elements, never the whole right-hand side, to the nested targets.
    fn child(self, n: Node) -> Option<Self> {
        match n.ty() {
            b"parenthesized_expression" | b"as_pattern_target" => Some(self),
            b"tuple_pattern" if grouped(n) => Some(self),
            b"pattern_list"
            | b"tuple_pattern"
            | b"list_pattern"
            | b"list_splat_pattern"
            | b"expression_list"
            | b"tuple"
            | b"list" => Some(match self {
                Self::Assign { .. } => Self::STORE,
                other => other,
            }),
            _ => None,
        }
    }
}

/// How an access knows the class of its receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Receiver {
    /// The first parameter of a method.
    Own,
    Parameter,
    Other,
}

#[derive(Debug, Clone)]
pub(crate) struct Site {
    pub receiver: Expr,
    pub source: Receiver,
    /// The receiver as written, when it is a plain name or a short path.
    pub object: Range<usize>,
    pub name: Range<usize>,
    /// For a private name, the class whose code this is.
    pub class: Option<usize>,
    pub access: Access,
}

/// Whether Python gives each class its own attribute of this name, so that
/// `self.__key` in a subclass is not the `__key` of its base.
pub(crate) fn private(name: &str) -> bool {
    name.starts_with("__") && !name.ends_with("__")
}

/// Where a class first says that it has a field. The first kind present
/// decides where the field is defined.
#[derive(serde::Serialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Origin {
    Class,
    Init,
    /// `__new__` and a dataclass's `__post_init__`.
    Setup,
    Slots,
    Method,
}

#[derive(Debug, Clone)]
pub(crate) struct Declared {
    pub origin: Origin,
    pub name: Range<usize>,
    pub span: Range<usize>,
    pub ty: Option<Range<usize>>,
}

/// What a class member is.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub(crate) enum Member {
    Field {
        origin: Origin,
        /// A bare class annotation describes an attribute without binding a value.
        class_value: bool,
        /// Written in the class body or with an annotation, rather than
        /// only assigned in a method.
        explicit: bool,
        /// The class of the value, when every assignment shows one.
        value: Option<Expr>,
        /// All assignments are neutral (e.g. `None`), so add no type constraint.
        neutral: bool,
        /// An annotation gives the value, not what is assigned.
        annotated: bool,
    },
    /// A property, with the class of its value.
    Property(Option<Expr>),
    /// An unannotated __new__ that returns the default allocation of cls.
    Allocator,
    /// A method, with the class of its result.
    Method(Option<Expr>),
    Class(usize),
    /// A name that is neither data nor a plain method.
    Other,
}

impl Member {
    /// Whether an attribute of this kind belongs to a base that has it as
    /// `base`. Assigning `self.total` calls the setter of an inherited
    /// property. Assigning an attribute that a base declares in so many
    /// words, or any inherited one outside an initializer, declares nothing
    /// new. Only a class body can declare a name again.
    pub(crate) fn yields(&self, base: &Self) -> bool {
        let Self::Field {
            origin, explicit, ..
        } = self
        else {
            return false;
        };
        match base {
            _ if matches!(origin, Origin::Class | Origin::Slots) => false,
            Self::Field { explicit: base, .. } => *origin == Origin::Method || !explicit && *base,
            _ => true,
        }
    }
}

#[derive(serde::Serialize, Debug, Default)]
pub(crate) enum Metaclass {
    #[default]
    Inherited,
    Explicit(Expr),
    Unknown,
}

#[derive(Debug, Default)]
pub(crate) struct Class {
    pub name: String,
    pub span: Range<usize>,
    pub bases: Vec<Option<Expr>>,
    pub metaclass: Metaclass,
    pub members: HashMap<String, Member>,
    pub fields: Vec<(String, Declared)>,
    /// An in-place operator can replace an inherited value without declaring a field.
    pub updates: BTreeSet<String>,
}

/// What a top-level name of a module is bound to.
#[derive(serde::Serialize, Debug, Clone)]
pub(crate) enum Bound {
    Class(usize),
    Function(Option<Expr>),
    Import(String, Option<String>),
    Value(Option<Expr>),
}

/// Keep import order in the field stamp without recording byte offsets.
#[derive(serde::Serialize, Debug)]
pub(crate) struct ModuleBinding {
    pub value: Bound,
    pub preceding_stars: usize,
    pub direct: bool,
}

impl ModuleBinding {
    /// Return the explicit candidates and the wildcard imports that can
    /// still replace them at this point in the module.
    pub(crate) fn visible(
        bindings: &[Self],
        count: usize,
        stars: usize,
        ordered: bool,
    ) -> Option<(&[Self], Range<usize>)> {
        let bounds = bindings.get(..count)?;
        if ordered && !bounds.is_empty() {
            let last = bounds.last()?;
            // A conditional assignment cannot establish the final binding.
            return last
                .direct
                .then_some((std::slice::from_ref(last), last.preceding_stars..stars));
        }
        Some((bounds, 0..stars))
    }
}

#[derive(Debug, Default)]
pub(crate) struct Facts {
    pub classes: Vec<Class>,
    pub module: HashMap<String, Vec<ModuleBinding>>,
    /// The modules `from module import *` names.
    pub stars: Vec<Option<String>>,
    /// A literal wildcard export list, including an explicitly empty one.
    pub all: Option<HashSet<String>>,
    pub sites: Vec<Site>,
}

// What binds a name in one scope.
#[derive(Clone)]
enum Bind {
    /// A class declaration whose exposed value may have been replaced.
    Class(Option<usize>),
    Function(Node),
    Import(String, Option<String>),
    /// The instance or the class a method runs on.
    Own(usize, bool),
    Parameter(Option<Node>),
    Annotated(Node),
    Value(Node),
    /// `None`, a deletion or a bare annotation: says nothing of a class.
    Neutral,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Module,
    TypeParameters,
    Function,
    // A comprehension: its targets are its own, all else is outside.
    Inner,
    Class(usize),
}

struct Scope<'t> {
    kind: Level,
    parent: usize,
    binds: HashMap<&'t str, Vec<(usize, Bind)>>,
    // The method of the class this scope belongs to: the class and how the
    // method declares fields.
    method: Option<(usize, Origin)>,
    decoration: Decoration,
    loops: Vec<Range<usize>>,
    // `isinstance(name, Type)` holds within the span.
    narrowed: HashMap<&'t str, Vec<Narrowing>>,
    // A global declaration also redirects reads with no assignment here.
    globals: HashSet<&'t str>,
    outer: Vec<&'t str>,
    // Attribute names from the leaf back to the receiver, ignoring grouping.
    assigned: HashSet<Vec<&'t str>>,
}

struct Narrowing {
    span: Range<usize>,
    ty: Node,
    // The condition is evaluated before the body, even when the body
    // appears first in a conditional expression.
    condition_end: usize,
}

struct Walker<'t> {
    src: &'t str,
    scopes: Vec<Scope<'t>>,
    // The scope each scope-opening node starts, by node address.
    opened: HashMap<usize, usize>,
    classes: Vec<Class>,
    // Class-body and method assignments of fields: class, name, what the
    // assignment declares and the value it gives.
    declared: Vec<(usize, &'t str, Declared, Given)>,
    others: Vec<(usize, &'t str, Member)>,
    // Class-body functions, whose results need every scope to be known.
    results: Vec<(usize, &'t str, Node, Decoration)>,
    // The enclosing scope and syntax node of each class.
    headers: Vec<(usize, Node)>,
    stars: Vec<Option<String>>,
    star_positions: Vec<usize>,
    direct: HashSet<usize>,
    // The value of each assignment, read once: a name can have many uses.
    values: std::cell::RefCell<HashMap<usize, Option<Expr>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassValue {
    Data,
    Callable,
    Unknown,
}

enum Reference<'a> {
    Known(&'a str, &'a str),
    Uncertain(&'a str),
}

impl Bind {
    fn import_reference<'a>(&'a self, member: Option<&'a str>) -> Option<Reference<'a>> {
        match (self, member) {
            (Self::Import(module, Some(name)), None) => Some(Reference::Known(module, name)),
            (Self::Import(module, None), Some(name)) => Some(Reference::Known(module, name)),
            _ => None,
        }
    }
}

// Only the resolved binding can give an annotation special semantics.
// A user-defined generic keeps its own identity even with the same name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnnotationForm {
    Wrapped,
    Union,
    Class,
    Own,
}

fn annotation_form(reference: Option<Reference<'_>>) -> Option<AnnotationForm> {
    let Reference::Known(module, name) = reference? else {
        return None;
    };
    match (module, name) {
        (
            "typing" | "typing_extensions",
            "Optional" | "Annotated" | "Final" | "ClassVar" | "Required" | "NotRequired"
            | "ReadOnly",
        ) => Some(AnnotationForm::Wrapped),
        ("typing" | "typing_extensions", "Union") => Some(AnnotationForm::Union),
        ("typing" | "typing_extensions", "Type") | ("builtins", "type") => {
            Some(AnnotationForm::Class)
        }
        ("typing" | "typing_extensions", "Self") => Some(AnnotationForm::Own),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Given {
    AnnotationOnly(Node, usize),
    Annotated(Node, usize),
    Value(Node, usize),
    Neutral,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Decoration {
    Plain,
    Static,
    Class,
    Property,
    CachedProperty,
    Accessor,
    Unknown,
}

fn is_named(n: Node, ty: &[u8]) -> bool {
    n.ty() == ty
}

// Children in source order without comments, which can stand anywhere.
fn parts(n: Node) -> Vec<Node> {
    let mut children = n.children();
    children.retain(|c| c.ty() != b"comment");
    children
}

// Parentheses without a comma group one assignment target.
fn grouped(pattern: Node) -> bool {
    !pattern.all_children().iter().any(|c| c.ty() == b",")
}

// Python evaluates one right-hand side before binding any target. The
// parser represents each successive target as a nested assignment.
fn assignment_chain(mut n: Node, targets: &mut Vec<(Node, Node)>) -> Node {
    targets.clear();
    loop {
        if let Some(left) = n.field(b"left") {
            targets.push((n, left));
        }
        match n.field(b"right") {
            Some(right) if right.ty() == b"assignment" => n = right,
            _ => return n,
        }
    }
}

fn unwrap_parens(mut n: Node) -> Node {
    while matches!(n.ty(), b"parenthesized_expression" | b"type") {
        let Some(&inner) = parts(n).first() else {
            break;
        };
        n = inner;
    }
    n
}

/// The facts of one file. `wanted` limits the accesses to names that some
/// class in the workspace declares. None when the parse fails or runs out
/// of `timeout_us`.
pub(crate) fn facts(
    source: &str,
    timeout_us: Option<u64>,
    wanted: &dyn Fn(&str) -> bool,
) -> Option<Facts> {
    let mut parser = Parser::new(unsafe { tree_sitter_python() });
    if let Some(micros) = timeout_us {
        // Tree-sitter reads zero as unlimited, even for an expired budget.
        parser.micros = micros.max(1);
    }
    let tree = parser.parse(source.as_bytes())?;
    let tree = reparse::recover(&mut parser, tree, source.as_bytes(), Language::Python);
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut walker = Walker::new(source);
    walker.bind(root);
    let sites = walker.accesses(root, Some(wanted));
    let module = walker.module();
    walker.finish(&module);
    Some(Facts {
        classes: walker.classes,
        module,
        stars: walker.stars,
        all: python_scopes::literal_all(root, source.as_bytes())
            .map(|names| names.into_iter().collect()),
        sites,
    })
}

/// Adds a `field` entity for each data attribute of the classes `rows`
/// declares. Existing entities are not touched.
pub(super) fn entities(
    root: Node,
    src: &[u8],
    out: &Declarations,
    entities: &mut Vec<Entity>,
) -> Facts {
    let owners: HashMap<usize, &[u8]> = out
        .rows
        .iter()
        .filter(|r| r.kind == super::Kind::Class)
        .filter_map(|r| Some((r.node.start(), out.names.get(r.name..r.name + r.len)?)))
        .collect();
    // Offsets must stay those of the file, so malformed bytes are blanked.
    let text = blanked(src);
    let mut walker = Walker::new(&text);
    walker.bind(root);
    // A module with no classes can still export a class alias or a factory.
    if walker.classes.is_empty() {
        return Facts {
            module: walker.module(),
            stars: walker.stars,
            ..Facts::default()
        };
    }
    walker.accesses(root, None);
    let module = walker.module();
    walker.finish(&module);
    // Line starts, so a field needs no node to find its lines.
    let mut lines = vec![0];
    lines.extend(
        src.iter()
            .enumerate()
            .filter(|b| *b.1 == b'\n')
            .map(|b| b.0 + 1),
    );
    let line = |at: usize| lines.partition_point(|&start| start <= at);
    let mut seen = HashSet::new();
    for class in &walker.classes {
        let Some(owner) = owners.get(&class.span.start) else {
            continue;
        };
        let owner = String::from_utf8_lossy(owner);
        for (name, field) in &class.fields {
            if !seen.insert((class.span.start, name)) {
                continue;
            }
            let ty = field
                .ty
                .clone()
                .and_then(|r| src.get(r))
                .map(|t| normalize(&String::from_utf8_lossy(t)))
                .unwrap_or_default();
            let mut signature = name.clone();
            if !ty.is_empty() {
                signature.push(' ');
                signature.push_str(&ty);
            }
            entities.push(Entity {
                kind: "field".into(),
                name: format!("{owner}.{name}"),
                name_line: line(field.name.start),
                start_line: line(field.span.start),
                end_line: line(field.span.end.max(field.span.start + 1) - 1),
                source_start_byte: field.span.start,
                source_end_byte: field.span.end,
                body_hash: hash(&ty),
                fingerprint: hash(&signature),
                signature,
                ..Default::default()
            });
        }
    }
    Facts {
        classes: walker.classes,
        module,
        stars: walker.stars,
        ..Facts::default()
    }
}

/// Keep public locations on the declarations. For change detection all
/// targets of a chain receive its final value, and fixed-size unpacking
/// assigns the corresponding part of that value to each name.
pub(super) fn field_values(root: Node, entities: &[Entity], ranges: &mut [Range<usize>]) {
    let fields: HashMap<_, _> = entities
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == "field")
        .map(|(i, e)| (e.source_start_byte, i))
        .collect();
    if fields.is_empty() {
        return;
    }
    let mut nodes = vec![root];
    let mut targets = Vec::new();
    let mut pairs = Vec::new();
    while let Some(n) = nodes.pop() {
        if n.ty() != b"assignment" {
            nodes.extend(n.children());
            continue;
        }
        let Some(value) = assignment_chain(n, &mut targets).field(b"right") else {
            continue;
        };
        for &(_, target) in &targets {
            // An ordinary field keeps its whole declaration, including its type.
            if targets.len() > 1 || target.ty() != b"identifier" {
                pairs.push((target, value));
            }
        }
        while let Some((target, value)) = pairs.pop() {
            match target.ty() {
                b"identifier" => {
                    if let Some(&i) = fields.get(&target.start()) {
                        ranges[i] = value.start()..value.end();
                    }
                }
                b"tuple_pattern" if grouped(target) => {
                    pairs.extend(parts(target).into_iter().map(|inner| (inner, value)));
                }
                b"pattern_list" | b"tuple_pattern" | b"list_pattern" => {
                    let value = unwrap_parens(value);
                    if !matches!(value.ty(), b"expression_list" | b"tuple" | b"list") {
                        continue;
                    }
                    let names = parts(target);
                    let values = parts(value);
                    if names.len() == values.len()
                        && !names.iter().any(|n| n.ty() == b"list_splat_pattern")
                        && !values.iter().any(|n| n.ty() == b"list_splat")
                    {
                        pairs.extend(names.into_iter().zip(values));
                    }
                }
                _ => {}
            }
        }
    }
}

/// The text of a file with malformed bytes blanked, which keeps offsets.
pub(crate) fn blanked(src: &[u8]) -> std::borrow::Cow<'_, str> {
    if let Ok(text) = std::str::from_utf8(src) {
        return text.into();
    }
    let mut text = String::with_capacity(src.len());
    for chunk in src.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(chunk.invalid().iter().map(|_| ' '));
    }
    text.into()
}

impl<'t> Walker<'t> {
    fn new(src: &'t str) -> Self {
        Self {
            src,
            scopes: vec![Scope {
                kind: Level::Module,
                parent: 0,
                binds: HashMap::new(),
                method: None,
                decoration: Decoration::Unknown,
                loops: Vec::new(),
                narrowed: HashMap::new(),
                globals: HashSet::new(),
                outer: Vec::new(),
                assigned: HashSet::new(),
            }],
            opened: HashMap::new(),
            classes: Vec::new(),
            declared: Vec::new(),
            others: Vec::new(),
            results: Vec::new(),
            headers: Vec::new(),
            stars: Vec::new(),
            star_positions: Vec::new(),
            direct: HashSet::new(),
            values: Default::default(),
        }
    }

    fn text(&self, n: Node) -> &'t str {
        self.src.get(n.start()..n.end()).unwrap_or("")
    }

    fn open(&mut self, n: Node, parent: usize, kind: Level) -> usize {
        let id = self.scopes.len();
        self.opened.insert(n.id as usize, id);
        // Comprehensions and nested functions run for the method they are
        // written in, but only the method's own code runs with it.
        self.scopes.push(Scope {
            kind,
            parent,
            binds: HashMap::new(),
            method: None,
            decoration: Decoration::Unknown,
            loops: Vec::new(),
            narrowed: HashMap::new(),
            globals: HashSet::new(),
            outer: Vec::new(),
            assigned: HashSet::new(),
        });
        id
    }

    // The scope the type parameters of a class or function live in, around
    // its own: `def f[T](x: T)` hides a `T` further out.
    fn generic(&mut self, n: Node, parent: usize) -> usize {
        let Some(list) = n.field(b"type_parameters") else {
            return parent;
        };
        let scope = self.open(n, parent, Level::TypeParameters);
        for parameter in parts(list) {
            // `T: Bound`, `*Ts` and `**P` name the parameter first.
            let mut leaf = parameter;
            while let Some(&inner) = parts(leaf).first() {
                leaf = inner;
            }
            if is_named(leaf, b"identifier") {
                self.put(scope, self.text(leaf), n.start(), Bind::Unknown);
            }
        }
        scope
    }

    fn attribute_path(&self, mut n: Node) -> Vec<&'t str> {
        let mut path = Vec::new();
        while is_named(n, b"attribute") && path.len() < EXPR_DEPTH {
            let (Some(object), Some(name)) = (n.field(b"object"), n.field(b"attribute")) else {
                break;
            };
            path.push(self.text(name));
            n = unwrap_parens(object);
        }
        path.push(self.text(n));
        path
    }

    fn put(&mut self, scope: usize, name: &'t str, at: usize, bind: Bind) {
        if !name.is_empty() {
            self.scopes[scope]
                .binds
                .entry(name)
                .or_default()
                .push((at, bind));
        }
    }

    // The scope a plain assignment in `scope` binds into: a comprehension
    // keeps only its own targets.
    fn holder(&self, mut scope: usize) -> usize {
        while self.scopes[scope].kind == Level::Inner {
            scope = self.scopes[scope].parent;
        }
        scope
    }

    // Collect bindings and mutations separately. An annotation can supply
    // a type without replacing the object reached through an attribute.
    fn targets(&mut self, scope: usize, target: Node, at: usize, operation: Operation) {
        let mut stack = vec![(target, operation)];
        while let Some((n, op)) = stack.pop() {
            match n.ty() {
                b"identifier" => {
                    let bind = match op {
                        Operation::Annotate(ty)
                        | Operation::Assign {
                            annotation: Some(ty),
                            ..
                        } => Bind::Annotated(ty),
                        Operation::Assign {
                            value: Some(value), ..
                        } => self.given(value),
                        Operation::Augment | Operation::Assign { .. } => Bind::Unknown,
                        Operation::Delete | Operation::Read => continue,
                    };
                    self.put(scope, self.text(n), at, bind);
                }
                b"attribute" if op.access() == Some(Access::Write) => {
                    let path = self.attribute_path(n);
                    self.scopes[scope].assigned.insert(path);
                }
                _ => {
                    if let Some(child) = op.child(n) {
                        stack.extend(parts(n).into_iter().map(|c| (c, child)));
                    }
                }
            }
        }
    }

    // First pass: every scope and what it binds.
    fn bind(&mut self, root: Node) {
        let mut functions = Vec::new();
        let mut targets = Vec::new();
        let mut aliases = HashMap::new();
        let mut stack = vec![(root, 0usize)];
        while let Some((n, mut scope)) = stack.pop() {
            let holder = self.holder(scope);
            match n.ty() {
                b"class_definition" => {
                    let id = self.classes.len();
                    let name = n.field(b"name").map_or("", |name| self.text(name));
                    self.classes.push(Class {
                        name: name.to_owned(),
                        span: n.start()..n.end(),
                        ..Default::default()
                    });
                    let around = self.generic(n, scope);
                    self.headers.push((around, n));
                    // The body still belongs to this class. Only the name
                    // and the enclosing class member see the decorated value.
                    let exposed = self.preserves_class(holder, n).then_some(id);
                    self.put(holder, name, n.start(), Bind::Class(exposed));
                    if let Level::Class(owner) = self.scopes[holder].kind {
                        self.others.push((
                            owner,
                            name,
                            exposed.map_or(Member::Other, Member::Class),
                        ));
                    }
                    let Some(body) = n.field(b"body") else {
                        continue;
                    };
                    let inner = self.open(n, around, Level::Class(id));
                    if let Some(bases) = n.field(b"superclasses") {
                        stack.push((bases, scope));
                    }
                    stack.push((body, inner));
                    continue;
                }
                b"function_definition" => {
                    let name = n.field(b"name").map_or("", |name| self.text(name));
                    self.put(holder, name, n.start(), Bind::Function(n));
                    let around = self.generic(n, scope);
                    let inner = self.open(n, around, Level::Function);
                    let first = n
                        .field(b"parameters")
                        .and_then(|p| self.parameters(inner, p));
                    functions.push((holder, inner, name, n, first));
                    if let Some(p) = n.field(b"parameters") {
                        // Defaults run outside the function.
                        stack.push((p, scope));
                    }
                    if let Some(body) = n.field(b"body") {
                        stack.push((body, inner));
                    }
                    continue;
                }
                b"lambda" => {
                    let inner = self.open(n, scope, Level::Function);
                    if let Some(p) = n.field(b"parameters") {
                        self.parameters(inner, p);
                        stack.push((p, scope));
                    }
                    if let Some(body) = n.field(b"body") {
                        stack.push((body, inner));
                    }
                    continue;
                }
                b"list_comprehension"
                | b"set_comprehension"
                | b"dictionary_comprehension"
                | b"generator_expression" => {
                    scope = self.open(n, scope, Level::Inner);
                }
                b"for_in_clause" => {
                    if let Some(left) = n.field(b"left") {
                        self.targets(scope, left, n.start(), Operation::STORE);
                    }
                }
                b"assignment" | b"augmented_assignment" => {
                    let last = assignment_chain(n, &mut targets);
                    let op = Operation::assignment(last);
                    let right = last.field(b"right");
                    let value = right.map(unwrap_parens);
                    // Resolve the binding before even the first target can
                    // shadow it, including in `run = alias = run`.
                    let mut kind = ClassValue::Data;
                    if let Some(v) =
                        value.filter(|_| matches!(self.scopes[holder].kind, Level::Class(_)))
                    {
                        kind = self.class_value(holder, v, &aliases, last.field(b"type").is_some());
                        if kind != ClassValue::Data {
                            aliases.insert(v.start(), kind);
                        }
                    }
                    for &(assignment, left) in &targets {
                        self.targets(holder, left, assignment.start(), op);
                        if matches!(op, Operation::Augment) {
                            if let Level::Class(owner) = self.scopes[holder].kind {
                                let name = unwrap_parens(left);
                                if is_named(name, b"identifier") {
                                    let name = self.text(name).to_owned();
                                    self.classes[owner].updates.insert(name);
                                }
                            }
                        } else {
                            self.class_body(holder, assignment, left, value, kind);
                        }
                    }
                    stack.extend(right.map(|r| (r, scope)));
                    stack.extend(last.field(b"type").map(|ty| (ty, scope)));
                    stack.extend(targets.iter().rev().map(|&(_, left)| (left, scope)));
                    continue;
                }
                b"delete_statement" => {
                    for target in parts(n) {
                        self.targets(holder, target, n.start(), Operation::Delete);
                    }
                }
                b"named_expression" => {
                    if let (Some(name), Some(value)) = (n.field(b"name"), n.field(b"value")) {
                        let bind = self.given(value);
                        self.put(holder, self.text(name), n.start(), bind);
                    }
                }
                b"for_statement" => {
                    if let Some(left) = n.field(b"left") {
                        self.targets(holder, left, n.start(), Operation::STORE);
                        self.blocked(holder, left);
                    }
                    self.repeats(holder, n);
                }
                b"while_statement" => self.repeats(holder, n),
                b"as_pattern" => {
                    // `with`, `except` and `case ... as name`.
                    for c in parts(n).into_iter().skip(1) {
                        self.targets(holder, c, n.start(), Operation::STORE);
                        self.blocked(holder, c);
                    }
                }
                b"case_pattern" | b"splat_pattern" => {
                    for c in parts(n) {
                        let names = if is_named(c, b"dotted_name") {
                            parts(c)
                        } else {
                            vec![c]
                        };
                        if let [only] = names[..] {
                            if is_named(only, b"identifier") {
                                self.put(holder, self.text(only), n.start(), Bind::Unknown);
                            }
                        }
                    }
                }
                b"global_statement" | b"nonlocal_statement" => {
                    for c in parts(n) {
                        let name = self.text(c);
                        if is_named(n, b"global_statement") {
                            self.scopes[holder].globals.insert(name);
                        }
                        self.scopes[holder].outer.push(name);
                    }
                }
                b"import_statement" | b"import_from_statement" => {
                    self.import(holder, n);
                    continue;
                }
                b"type_alias_statement" | b"exec_statement" => continue,
                b"if_statement"
                | b"elif_clause"
                | b"conditional_expression"
                | b"boolean_operator"
                | b"assert_statement" => self.narrow(holder, n),
                b"block" => self.guards(holder, n),
                _ => {}
            }
            stack.extend(n.children().into_iter().rev().map(|c| (c, scope)));
        }
        // Any module can supply a wildcard import. Only unconditional
        // statements establish a definite binding for its consumers.
        for statement in parts(root) {
            let statement = statement.field(b"definition").unwrap_or(statement);
            self.direct.insert(statement.start());
        }
        for (star, at) in self.stars.iter_mut().zip(&self.star_positions) {
            if !self.direct.contains(at) {
                *star = None;
            }
        }
        // An assignment to a `global` or `nonlocal` name changes a scope
        // further out, at a time the text does not show.
        for scope in 1..self.scopes.len() {
            for name in std::mem::take(&mut self.scopes[scope].outer) {
                if self.scopes[scope].binds.remove(name).is_none() {
                    continue;
                }
                let home = self.binding(scope, name).unwrap_or(0);
                self.put(home, name, 0, Bind::Unknown);
            }
        }
        // Resolve each stack once after binding the enclosing scopes. In
        // definition order, an accessor can refer to the preceding property.
        for (outer, inner, name, n, first) in functions {
            let kind = self.decoration(outer, n, name);
            self.scopes[inner].decoration = kind;
            let Level::Class(id) = self.scopes[outer].kind else {
                continue;
            };
            self.results.push((id, name, n, kind));
            let class = match kind {
                Decoration::Class => true,
                Decoration::Plain
                | Decoration::Property
                | Decoration::CachedProperty
                | Decoration::Accessor => false,
                Decoration::Static | Decoration::Unknown => continue,
            };
            let origin = match name {
                "__init__" => Origin::Init,
                "__new__" | "__post_init__" => Origin::Setup,
                _ => Origin::Method,
            };
            let frame = &mut self.scopes[inner];
            frame.method = Some((id, origin));
            if let Some((_, binding)) =
                first.and_then(|name| frame.binds.get_mut(name)?.first_mut())
            {
                *binding = Bind::Own(id, class);
            }
        }
        // Only the builtin `isinstance` says what a name is, and all that
        // binds the name is known only now.
        for scope in 0..self.scopes.len() {
            if self.binding(scope, "isinstance").is_some() {
                let holder = self.holder(scope);
                self.scopes[holder].narrowed.clear();
            }
        }
    }

    // Only the outermost loops count, and they never overlap.
    fn repeats(&mut self, scope: usize, n: Node) {
        let loops = &mut self.scopes[scope].loops;
        if loops.last().is_none_or(|l| l.end <= n.start()) {
            loops.push(n.start()..n.end());
        }
    }

    // `name` is a `ty` within `span`.
    fn holds(
        &mut self,
        scope: usize,
        name: &'t str,
        span: Range<usize>,
        ty: Node,
        condition_end: usize,
    ) {
        let checks = self.scopes[scope].narrowed.entry(name).or_default();
        if checks.len() < BINDS {
            checks.push(Narrowing {
                span,
                ty,
                condition_end,
            });
        }
    }

    // What a value says about the name it is given to.
    fn given(&self, value: Node) -> Bind {
        let value = unwrap_parens(value);
        match value.ty() {
            b"none" => Bind::Neutral,
            _ => Bind::Value(value),
        }
    }

    fn import(&mut self, scope: usize, n: Node) {
        let text = |n: Node| -> String { self.text(n).split_whitespace().collect() };
        let module = n.field(b"module_name");
        let from = module.map(text);
        let mut binds = Vec::new();
        let mut star = None;
        for item in parts(n) {
            if module.is_some_and(|m| m.id == item.id) {
                continue;
            }
            let (name, alias) = match item.ty() {
                b"dotted_name" => (Some(item), None),
                b"aliased_import" => (item.field(b"name"), item.field(b"alias")),
                b"wildcard_import" => {
                    star = from.clone();
                    continue;
                }
                _ => continue,
            };
            let Some(name) = name else { continue };
            let local = match alias {
                Some(alias) => self.text(alias),
                None => parts(name).first().map_or("", |first| self.text(*first)),
            };
            let bind = match (&from, alias) {
                (Some(module), _) => Bind::Import(module.clone(), Some(text(name))),
                (None, Some(_)) => Bind::Import(text(name), None),
                // `import a.b` binds `a`.
                (None, None) => Bind::Import(local.to_owned(), None),
            };
            binds.push((local, bind));
        }
        for (local, bind) in binds {
            self.put(scope, local, n.start(), bind);
            if let Level::Class(owner) = self.scopes[scope].kind {
                self.others.push((owner, local, Member::Other));
            }
        }
        if let Some(module) = star {
            if scope == 0 {
                self.stars.push(Some(module));
                self.star_positions.push(n.start());
            }
        }
    }

    // Require a real property binding, not just an attribute named getter.
    fn property_before(&self, scope: usize, name: &str, at: usize) -> bool {
        let Some(binds) = self.scopes[scope].binds.get(name) else {
            return false;
        };
        if binds.len() > BINDS {
            return false;
        }
        let Some((_, Bind::Function(previous))) = binds.iter().rev().find(|(pos, _)| *pos < at)
        else {
            return false;
        };
        self.opened
            .get(&(previous.id as usize))
            .is_some_and(|&inner| {
                matches!(
                    self.scopes[inner].decoration,
                    Decoration::Property | Decoration::Accessor
                )
            })
    }

    fn decorators(n: Node) -> impl Iterator<Item = Node> {
        let parent = unsafe { wrapper::ts_node_parent(n) };
        (!parent.id.is_null() && parent.ty() == b"decorated_definition")
            .then(|| parts(parent))
            .into_iter()
            .flatten()
            .filter(|d| d.ty() == b"decorator")
    }

    // Any wrapper in the stack can replace the class. Resolve the
    // decorators in the enclosing scope before binding the class name.
    fn preserves_class(&self, scope: usize, n: Node) -> bool {
        Self::decorators(n).all(|d| {
            let [value] = parts(d)[..] else { return false };
            let value = unwrap_parens(value);
            if value.ty() == b"call" {
                let (Some(factory), Some(args)) =
                    (value.field(b"function"), value.field(b"arguments"))
                else {
                    return false;
                };
                // dataclass(C) decorates C immediately. Only the keyword
                // configuration form returns a decorator for this class.
                return self.origin(scope, factory, 0) == Some(("dataclasses", "dataclass"))
                    && args.ty() == b"argument_list"
                    && parts(args).into_iter().all(|arg| {
                        arg.ty() == b"keyword_argument"
                            && arg
                                .field(b"name")
                                .is_some_and(|name| self.text(name) != "cls")
                    });
            }
            matches!(
                self.origin(scope, value, 0),
                Some(("dataclasses", "dataclass") | ("typing", "final") | ("enum", "unique"))
            )
        })
    }

    // One unresolved wrapper can change both the receiver and the result.
    fn decoration(&self, scope: usize, n: Node, name: &str) -> Decoration {
        let implicit = if matches!(self.scopes[scope].kind, Level::Class(_))
            && matches!(name, "__new__" | "__init_subclass__" | "__class_getitem__")
        {
            Decoration::Class
        } else {
            Decoration::Plain
        };
        let mut kind = implicit;
        let mut descriptor = false;
        for d in Self::decorators(n) {
            let [value] = parts(d)[..] else {
                return Decoration::Unknown;
            };
            let value = unwrap_parens(value);
            kind = match self.origin(scope, value, 0) {
                Some(("builtins", "staticmethod")) => Decoration::Static,
                Some(("builtins", "classmethod")) => Decoration::Class,
                Some(("builtins", "property") | ("abc", "abstractproperty")) => {
                    Decoration::Property
                }
                Some(("functools", "cached_property")) => Decoration::CachedProperty,
                Some(("typing", "override" | "final") | ("abc", "abstractmethod")) => continue,
                _ if value
                    .field(b"object")
                    .is_some_and(|o| is_named(o, b"identifier") && self.text(o) == name)
                    && self.property_before(scope, name, n.start()) =>
                {
                    match value.field(b"attribute").map(|a| self.text(a)) {
                        Some("getter") => Decoration::Property,
                        Some("setter" | "deleter") => Decoration::Accessor,
                        _ => return Decoration::Unknown,
                    }
                }
                _ => return Decoration::Unknown,
            };
            if descriptor {
                return Decoration::Unknown;
            }
            descriptor = true;
        }
        kind
    }

    // Bind the declared types first. Only a proven method receiver
    // replaces the first parameter with the owning class or instance.
    fn parameters(&mut self, scope: usize, list: Node) -> Option<&'t str> {
        let mut params = parts(list).into_iter();
        let first = self.parameter(scope, params.next()?);
        for p in params {
            self.parameter(scope, p);
        }
        first
    }

    fn parameter(&mut self, scope: usize, n: Node) -> Option<&'t str> {
        let name = match n.ty() {
            b"identifier" => Some(n),
            b"typed_parameter" => parts(n).first().copied(),
            b"default_parameter" | b"typed_default_parameter" => n.field(b"name"),
            b"list_splat_pattern" | b"dictionary_splat_pattern" => {
                if let Some(&inner) = parts(n).first() {
                    self.put(scope, self.text(inner), n.start(), Bind::Unknown);
                }
                return None;
            }
            _ => None,
        };
        let name = name?;
        if name.ty() != b"identifier" {
            // `*args: T` and `**kwargs: T` hold a tuple and a dictionary.
            if let Some(&inner) = parts(name).first() {
                self.put(scope, self.text(inner), n.start(), Bind::Unknown);
            }
            return None;
        }
        let name = self.text(name);
        self.put(scope, name, n.start(), Bind::Parameter(n.field(b"type")));
        Some(name)
    }

    // A class-body name that a loop or `with` binds is no declaration.
    fn blocked(&mut self, scope: usize, target: Node) {
        if let Level::Class(owner) = self.scopes[scope].kind {
            let mut stack = vec![target];
            while let Some(n) = stack.pop() {
                if is_named(n, b"identifier") {
                    self.others.push((owner, self.text(n), Member::Other));
                } else if !is_named(n, b"attribute") && !is_named(n, b"subscript") {
                    stack.extend(parts(n));
                }
            }
        }
    }

    // An alias keeps the classification of the value it captured, even
    // if the original name is later assigned a different value.
    fn class_value(
        &self,
        scope: usize,
        value: Node,
        aliases: &HashMap<usize, ClassValue>,
        annotated: bool,
    ) -> ClassValue {
        use ClassValue::{Callable, Data, Unknown};
        match value.ty() {
            b"lambda" if !annotated => Callable,
            b"identifier" => match self.scopes[scope]
                .binds
                .get(self.text(value))
                .and_then(|b| b.last())
            {
                Some((_, Bind::Function(_) | Bind::Class(Some(_)))) => Callable,
                Some((_, Bind::Class(None))) => Unknown,
                Some((_, Bind::Value(v))) => aliases.get(&v.start()).copied().unwrap_or(Data),
                _ => Data,
            },
            b"call" => match value
                .field(b"function")
                .and_then(|f| self.reference(scope, f, 0))
            {
                Some(
                    Reference::Known("builtins", "property" | "staticmethod" | "classmethod")
                    | Reference::Known("functools", "cached_property"),
                ) => Callable,
                // A possible descriptor is not evidence of a data field.
                // Other constructor names are unaffected by wildcard imports.
                Some(Reference::Uncertain(
                    "property" | "staticmethod" | "classmethod" | "cached_property",
                )) => Unknown,
                _ => Data,
            },
            _ => Data,
        }
    }

    // An assignment directly in a class body.
    fn class_body(
        &mut self,
        scope: usize,
        n: Node,
        left: Node,
        value: Option<Node>,
        kind: ClassValue,
    ) {
        let Level::Class(owner) = self.scopes[scope].kind else {
            return;
        };
        let ty = n.field(b"type");
        let mut left = unwrap_parens(left);
        let mut span = n.start()..n.end();
        while left.ty() == b"tuple_pattern" && grouped(left) {
            let [inner] = parts(left)[..] else { return };
            left = inner;
            span = left.start()..left.end();
        }
        if is_named(left, b"identifier") {
            let name = self.text(left);
            if name == "__slots__" {
                if let Some(value) = value {
                    self.slots(owner, value);
                }
                self.others.push((owner, name, Member::Other));
                return;
            }
            if name == "_" {
                return;
            }
            if kind != ClassValue::Data {
                self.others.push((owner, name, Member::Other));
                return;
            }
            let given = match (ty, value) {
                (Some(ty), None) => Given::AnnotationOnly(ty, scope),
                (Some(ty), Some(_)) => Given::Annotated(ty, scope),
                (None, Some(v)) if v.ty() == b"none" => Given::Neutral,
                (None, Some(v)) => Given::Value(v, scope),
                _ => Given::Unknown,
            };
            let declared = Declared {
                origin: Origin::Class,
                name: left.start()..left.end(),
                span,
                ty: ty.map(|t| t.start()..t.end()),
            };
            self.declared.push((owner, name, declared, given));
            return;
        }
        let mut stack = vec![left];
        while let Some(t) = stack.pop() {
            match t.ty() {
                b"identifier" if self.text(t) != "_" => {
                    let span = t.start()..t.end();
                    let declared = Declared {
                        origin: Origin::Class,
                        name: span.clone(),
                        span,
                        ty: None,
                    };
                    self.declared
                        .push((owner, self.text(t), declared, Given::Unknown));
                }
                b"pattern_list" | b"tuple_pattern" | b"list_pattern" | b"list_splat_pattern" => {
                    stack.extend(parts(t).into_iter().rev());
                }
                _ => {}
            }
        }
    }

    // `__slots__` as a literal string, tuple, list, set or dictionary.
    fn slots(&mut self, owner: usize, value: Node) {
        let value = unwrap_parens(value);
        let items = match value.ty() {
            b"string" => vec![value],
            b"tuple" | b"list" | b"set" | b"expression_list" => parts(value),
            b"dictionary" => parts(value)
                .into_iter()
                .filter_map(|p| p.field(b"key"))
                .collect(),
            _ => return,
        };
        for item in items.into_iter().filter(|i| is_named(*i, b"string")) {
            let content: Vec<_> = parts(item)
                .into_iter()
                .filter(|c| is_named(*c, b"string_content"))
                .collect();
            let [content] = content[..] else { continue };
            let name = self.text(content);
            if !identifier(name) || matches!(name, "__dict__" | "__weakref__") {
                continue;
            }
            let span = content.start()..content.end();
            let declared = Declared {
                origin: Origin::Slots,
                name: span.clone(),
                span,
                ty: None,
            };
            self.declared.push((owner, name, declared, Given::Neutral));
        }
    }

    // The names `condition` shows to be of one class where it holds, or
    // where it fails.
    fn checks(&self, condition: Node, holds: bool) -> Vec<(&'t str, Node)> {
        let mut out = Vec::new();
        let mut stack = vec![(condition, holds)];
        while let Some((n, holds)) = stack.pop() {
            match n.ty() {
                b"parenthesized_expression" => {
                    stack.extend(parts(n).into_iter().map(|c| (c, holds)));
                }
                b"not_operator" => {
                    stack.extend(n.field(b"argument").map(|c| (c, !holds)));
                }
                b"boolean_operator" => {
                    // Both sides of `and` hold with it; both sides of `or`
                    // fail with it.
                    let and = n
                        .all_children()
                        .iter()
                        .any(|c| c.ty() == b"and" && c.end() - c.start() == 3);
                    if and == holds {
                        stack.extend(parts(n).into_iter().map(|c| (c, holds)));
                    }
                }
                b"call" if holds => {
                    let (Some(f), Some(args)) = (n.field(b"function"), n.field(b"arguments"))
                    else {
                        continue;
                    };
                    if let ("isinstance", [name, ty]) = (self.text(f), &parts(args)[..]) {
                        if is_named(*name, b"identifier")
                            && matches!(ty.ty(), b"identifier" | b"attribute")
                        {
                            out.push((self.text(*name), *ty));
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn narrow(&mut self, scope: usize, n: Node) {
        let (checks, span, condition_end) = match n.ty() {
            b"boolean_operator" => {
                let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) else {
                    return;
                };
                let and = n.all_children().iter().any(|c| c.ty() == b"and");
                (
                    self.checks(left, and),
                    right.start()..right.end(),
                    left.end(),
                )
            }
            b"conditional_expression" => {
                let [value, condition, _] = parts(n)[..] else {
                    return;
                };
                (
                    self.checks(condition, true),
                    value.start()..value.end(),
                    condition.end(),
                )
            }
            b"assert_statement" => {
                let Some(&condition) = parts(n).first() else {
                    return;
                };
                let block = unsafe { wrapper::ts_node_parent(n) };
                if block.id.is_null() {
                    return;
                }
                (
                    self.checks(condition, true),
                    n.end()..block.end(),
                    condition.end(),
                )
            }
            _ => {
                let (Some(condition), Some(body)) =
                    (n.field(b"condition"), n.field(b"consequence"))
                else {
                    return;
                };
                (
                    self.checks(condition, true),
                    body.start()..body.end(),
                    condition.end(),
                )
            }
        };
        for (name, ty) in checks {
            self.holds(scope, name, span.clone(), ty, condition_end);
        }
    }

    // `if not isinstance(x, T): return` leaves a T for the rest of a block.
    fn guards(&mut self, scope: usize, block: Node) {
        for n in block.children() {
            if n.ty() != b"if_statement" || n.field(b"alternative").is_some() {
                continue;
            }
            let (Some(condition), Some(body)) = (n.field(b"condition"), n.field(b"consequence"))
            else {
                continue;
            };
            let leaves = parts(body).last().is_some_and(|last| {
                matches!(
                    last.ty(),
                    b"return_statement"
                        | b"raise_statement"
                        | b"continue_statement"
                        | b"break_statement"
                )
            });
            if !leaves {
                continue;
            }
            for (name, ty) in self.checks(condition, false) {
                self.holds(scope, name, n.end()..block.end(), ty, condition.end());
            }
        }
    }

    // Bindings and type guards follow the same lexical path. A class body
    // is visible only to code directly in it. A global skips straight to
    // the module, even when only a wildcard import might supply the name.
    fn lookup_scopes<'a>(
        &'a self,
        scope: usize,
        name: &'a str,
    ) -> impl Iterator<Item = usize> + use<'a, 't> {
        let mut next = Some(scope);
        let mut direct = true;
        std::iter::from_fn(move || loop {
            let at = next?;
            let s = &self.scopes[at];
            let visible = direct || !matches!(s.kind, Level::Class(_));
            next = match s.kind {
                Level::Module => None,
                _ if visible && s.globals.contains(name) => Some(0),
                _ => Some(s.parent),
            };
            // Type parameters hide matching names, but an annotation in
            // a generic method can still see its enclosing class.
            direct &= matches!(s.kind, Level::Inner | Level::TypeParameters);
            if visible {
                return Some(at);
            }
        })
    }

    fn binding(&self, scope: usize, name: &str) -> Option<usize> {
        self.lookup_scopes(scope, name)
            .find(|&at| self.scopes[at].binds.contains_key(name))
    }

    // Function bodies consult the final globals. Module and class bodies
    // can capture a value before another import changes the same name.
    fn module_name(&self, mut scope: usize, name: &str, at: usize) -> Expr {
        if !self.stars.is_empty() {
            while scope != 0 {
                if self.scopes[scope].kind == Level::Function {
                    return Expr::Name(name.to_owned());
                }
                scope = self.scopes[scope].parent;
            }
            let stars = self.star_positions.partition_point(|pos| *pos < at);
            let binds = self.scopes[0]
                .binds
                .get(name)
                .map_or(&[][..], Vec::as_slice);
            if binds.len() <= BINDS {
                let count = binds.iter().take_while(|(pos, _)| *pos < at).count();
                if stars != self.stars.len() || count != binds.len() {
                    return Expr::Captured(name.to_owned(), count, stars);
                }
            }
        }
        Expr::Name(name.to_owned())
    }

    // The value of the variable `name` at `at`, when every assignment that
    // can reach the place leads somewhere. All must agree.
    fn variable(&self, scope: usize, name: &str, at: usize, depth: usize) -> Option<Expr> {
        let found = self.binding(scope, name);
        // The innermost check around the use says more than a declaration.
        for inner in self.lookup_scopes(scope, name) {
            let s = &self.scopes[inner];
            if let Some(checks) = s.narrowed.get(name) {
                let check = checks
                    .iter()
                    .filter(|c| c.span.contains(&at))
                    .min_by_key(|c| c.span.len());
                if let Some(check) = check {
                    let rebound = found.is_some_and(|f| {
                        self.scopes[f].binds[name].iter().any(|(b, _)| {
                            check.span.contains(b)
                                || (check.ty.end()..check.condition_end).contains(b)
                        })
                    });
                    if !rebound {
                        return Some(self.expr(inner, check.ty, depth + 1)?.instance());
                    }
                }
            }
            if Some(inner) == found {
                break;
            }
        }
        let home = found.unwrap_or(0);
        if home == 0 {
            return Some(self.module_name(scope, name, at));
        }
        let scope_ = &self.scopes[home];
        let loops = &scope_.loops;
        let around = loops
            .get(loops.partition_point(|l| l.end <= at))
            .filter(|l| l.contains(&at));
        let same = self.holder(scope) == home;
        let mut values = Vec::new();
        let binds = &scope_.binds[name];
        if binds.len() > BINDS {
            return None;
        }
        let class = binds.len() == 1;
        for (pos, bind) in binds {
            if same && !class && *pos >= at && !around.is_some_and(|l| l.contains(pos)) {
                continue;
            }
            values.push(match bind {
                Bind::Neutral => continue,
                Bind::Class(id) => Expr::Class((*id)?),
                Bind::Function(f) => Expr::Returns(Box::new(self.result(*f, depth)?)),
                Bind::Import(module, member) => Expr::Import(module.clone(), member.clone()),
                Bind::Own(id, class) => {
                    let own = Expr::Class(*id);
                    if *class {
                        own
                    } else {
                        own.instance()
                    }
                }
                // Parameter and return annotations share the enclosing
                // declaration scope, outside the function's own bindings.
                Bind::Parameter(ty) => self.annotation(scope_.parent, (*ty)?, depth + 1)?,
                Bind::Annotated(ty) => self.annotation(home, *ty, depth + 1)?,
                Bind::Value(value) => self.assigned(home, name, *value, depth + 1)?,
                Bind::Unknown => return None,
            });
        }
        any(values)
    }

    fn assigned(&self, scope: usize, name: &str, value: Node, depth: usize) -> Option<Expr> {
        let key = value.id as usize;
        if let Some(known) = self.values.borrow().get(&key) {
            return known.clone();
        }
        // A value that reads the name it is given to stays unknown.
        self.values.borrow_mut().insert(key, None);
        let found = self.assignment(scope, name, value, depth);
        self.values.borrow_mut().insert(key, found.clone());
        found
    }

    fn assignment(&self, scope: usize, name: &str, value: Node, depth: usize) -> Option<Expr> {
        // `x = x or T()` says nothing new about x itself.
        if is_named(value, b"boolean_operator") {
            let left = unwrap_parens(value.field(b"left")?);
            if is_named(left, b"identifier") && self.text(left) == name {
                return self.expr(scope, value.field(b"right")?, depth);
            }
        }
        self.expr(scope, value, depth)
    }

    // A bare function binding is called without descriptor lookup.
    fn result(&self, f: Node, depth: usize) -> Option<Expr> {
        match self.scopes[*self.opened.get(&(f.id as usize))?].decoration {
            Decoration::Plain | Decoration::Static => self.return_type(f, depth),
            _ => None,
        }
    }

    // A coroutine has to be awaited first, which is not followed.
    fn return_type(&self, f: Node, depth: usize) -> Option<Expr> {
        if f.all_children().first().is_some_and(|c| c.ty() == b"async") {
            return None;
        }
        let scope = self.scopes[*self.opened.get(&(f.id as usize))?].parent;
        self.annotation(scope, f.field(b"return_type")?, depth + 1)
    }

    /// The class of the values an annotation allows, besides None.
    fn annotation(&self, scope: usize, n: Node, depth: usize) -> Option<Expr> {
        if depth > EXPR_DEPTH {
            return None;
        }
        let n = unwrap_parens(n);
        match n.ty() {
            b"identifier" | b"attribute" => {
                if matches!(self.parsed_form(scope, n), Some(AnnotationForm::Own)) {
                    return Some(Expr::Own);
                }
                let mut ty = self.expr(scope, n, depth + 1)?;
                // Eager and deferred annotations must agree on the
                // binding, including the root of a qualified name.
                let mut root = &mut ty;
                while let Expr::Attr(parent, _) | Expr::Private(parent, ..) = root {
                    root = parent;
                }
                if let Expr::Captured(name, ..) = root {
                    let late = Expr::Name(name.clone());
                    *root = Expr::Any(vec![late, root.clone()]);
                }
                Some(ty.instance())
            }
            b"string" => {
                let content: Vec<_> = parts(n);
                let [_, content, _] = content[..] else {
                    return None;
                };
                self.spelled(scope, self.text(content), n.start())
            }
            b"binary_operator" | b"union_type" => {
                let mut all = Vec::new();
                for part in parts(n) {
                    if unwrap_parens(part).ty() != b"none" {
                        all.push(self.annotation(scope, part, depth + 1)?);
                    }
                }
                any(all)
            }
            b"generic_type" | b"subscript" => {
                let children = parts(n);
                let (head, args) = children.split_first()?;
                let args: Vec<_> = if is_named(n, b"generic_type") {
                    args.first().map(|a| parts(*a)).unwrap_or_default()
                } else {
                    args.to_vec()
                };
                match self.parsed_form(scope, *head) {
                    Some(AnnotationForm::Wrapped) => {
                        self.annotation(scope, *args.first()?, depth + 1)
                    }
                    Some(AnnotationForm::Union) => {
                        let mut all = Vec::new();
                        for part in args {
                            if unwrap_parens(part).ty() != b"none" {
                                all.push(self.annotation(scope, part, depth + 1)?);
                            }
                        }
                        any(all)
                    }
                    // The class object itself.
                    Some(AnnotationForm::Class) => {
                        match self.annotation(scope, *args.first()?, depth + 1)? {
                            Expr::Of(class) => Some(*class),
                            _ => None,
                        }
                    }
                    _ => self.annotation(scope, *head, depth + 1),
                }
            }
            _ => None,
        }
    }

    fn parsed_form(&self, scope: usize, node: Node) -> Option<AnnotationForm> {
        let (local, member) = self.reference_parts(scope, node)?;
        let mut budget = BINDS;
        self.bound_form(scope, local, member, 0, &mut budget)
    }

    // Fallback imports can name different modules yet have the same
    // annotation semantics. Compare every alternative, including aliases,
    // within one budget so that branching or cyclic aliases stay bounded.
    fn bound_form(
        &self,
        scope: usize,
        local: &'t str,
        member: Option<&'t str>,
        depth: usize,
        budget: &mut usize,
    ) -> Option<AnnotationForm> {
        if depth > EXPR_DEPTH {
            return None;
        }
        let Some(home) = self.binding(scope, local) else {
            return annotation_form(self.free_reference(local, member));
        };
        if self.wildcard_uncertain(home) {
            return None;
        }
        let binds = &self.scopes[home].binds[local];
        *budget = budget.checked_sub(binds.len())?;
        let mut forms = binds.iter().map(|(_, bind)| match bind {
            Bind::Value(node) if member.is_none() => {
                let (name, item) = self.reference_parts(home, *node)?;
                self.bound_form(home, name, item, depth + 1, budget)
            }
            _ => annotation_form(bind.import_reference(member)),
        });
        let first = forms.next()??;
        forms.all(|form| form == Some(first)).then_some(first)
    }

    // Quoted annotations have a string content node instead of a name
    // expression. Resolve its dotted name through the same lexical bindings.
    fn quoted_form(&self, scope: usize, name: &'t str) -> Option<AnnotationForm> {
        let (local, member) = match name.split_once('.') {
            Some((local, member)) => {
                let path = [member, local];
                if self
                    .lookup_scopes(scope, local)
                    .any(|s| self.scopes[s].assigned.contains(path.as_slice()))
                {
                    return None;
                }
                (local, Some(member))
            }
            None => (name, None),
        };
        let mut budget = BINDS;
        self.bound_form(scope, local, member, 0, &mut budget)
    }

    // A quoted annotation: a dotted name, a simple generic or a nullable name.
    fn spelled(&self, scope: usize, text: &'t str, at: usize) -> Option<Expr> {
        let mut text = text.trim();
        if let Some((head, args)) = text.split_once('[') {
            let inner = args.strip_suffix(']')?.trim();
            text = match self.quoted_form(scope, head.trim()) {
                Some(AnnotationForm::Wrapped) => inner,
                None if inner.split('.').all(identifier) => head.trim(),
                _ => return None,
            };
        }
        if let Some((left, right)) = text.split_once('|') {
            text = match (left.trim(), right.trim()) {
                ("None", name) | (name, "None") => name,
                _ => return None,
            };
        }
        let text = text.trim_matches(['\'', '"']);
        if matches!(self.quoted_form(scope, text), Some(AnnotationForm::Own)) {
            return Some(Expr::Own);
        }
        let mut names = text.split('.');
        let first = names.next().filter(|n| identifier(n))?;
        // A quoted name is looked up late, when every class exists.
        let mut found = self.named(scope, first, at);
        for name in names {
            if !identifier(name) {
                return None;
            }
            found = Some(self.attribute(scope, found?, name)?);
        }
        Some(found?.instance())
    }

    fn named(&self, scope: usize, name: &str, at: usize) -> Option<Expr> {
        match self.binding(scope, name) {
            Some(home) if home != 0 => match &self.scopes[home].binds[name][..] {
                [(_, Bind::Class(id))] => id.map(Expr::Class),
                [(_, Bind::Import(module, member))] => {
                    Some(Expr::Import(module.clone(), member.clone()))
                }
                // A field named like the type it holds, `account: Account`
                // with `Account` further out, still names the type.
                _ if matches!(self.scopes[home].kind, Level::Class(_)) => {
                    self.named(self.scopes[home].parent, name, at)
                }
                _ => None,
            },
            _ => Some(Expr::Name(name.to_owned())),
        }
    }

    // `object.name` in the code of `scope`.
    fn attribute(&self, scope: usize, object: Expr, name: &str) -> Option<Expr> {
        let (object, name) = (Box::new(object), name.to_owned());
        if !private(&name) {
            return Some(Expr::Attr(object, name));
        }
        let class = self.class_of(scope, &name)?;
        Some(Expr::Private(object, class, name))
    }

    // The class whose private `name` the code of `scope` means.
    fn class_of(&self, mut scope: usize, name: &str) -> Option<usize> {
        if !private(name) {
            return None;
        }
        loop {
            match self.scopes[scope].kind {
                Level::Class(id) => return Some(id),
                Level::Module => return None,
                _ => scope = self.scopes[scope].parent,
            }
        }
    }

    // Whether the function around `n` assigns this attribute of another
    // object, so that the class of that object no longer says what it
    // holds. What a method gives its own object counts for the class.
    fn replaced(&self, scope: usize, n: Node) -> bool {
        if n.field(b"object")
            .is_some_and(|object| self.source(scope, unwrap_parens(object)) == Receiver::Own)
        {
            return false;
        }
        scope != 0 && self.assigned_path(scope, n, None)
    }

    // An implicit constructor call also depends on the binding of
    // __new__. Check the same path as for an explicit attribute call.
    fn assigned_path(&self, mut scope: usize, n: Node, member: Option<&str>) -> bool {
        let mut path = None;
        loop {
            let assigned = &self.scopes[scope].assigned;
            if !assigned.is_empty() {
                let path = path.get_or_insert_with(|| {
                    let mut path = self.attribute_path(n);
                    if let Some(member) = member {
                        path.insert(0, member);
                    }
                    path
                });
                if assigned.contains(path.as_slice()) {
                    return true;
                }
            }
            if scope == 0 {
                return false;
            }
            scope = self.scopes[scope].parent;
            if scope == 0 && member.is_none() {
                return false;
            }
        }
    }

    /// What an expression leads to, or None when nothing shows it.
    fn expr(&self, scope: usize, n: Node, depth: usize) -> Option<Expr> {
        if depth > EXPR_DEPTH {
            return None;
        }
        let found = match n.ty() {
            b"identifier" => self.variable(scope, self.text(n), n.start(), depth + 1)?,
            b"attribute" => {
                if self.replaced(scope, n) {
                    return None;
                }
                let object = self.expr(scope, n.field(b"object")?, depth + 1)?;
                self.attribute(scope, object, self.text(n.field(b"attribute")?))?
            }
            b"parenthesized_expression" => self.expr(scope, *parts(n).first()?, depth + 1)?,
            b"named_expression" => self.expr(scope, n.field(b"value")?, depth + 1)?,
            // `Generic[T](...)` constructs a Generic.
            b"subscript" => {
                let value = n.field(b"value")?;
                match self.expr(scope, value, depth + 1)? {
                    class @ (Expr::Name(_)
                    | Expr::Captured(..)
                    | Expr::Class(_)
                    | Expr::Import(..)
                    | Expr::Attr(..)) => Expr::Generic(Box::new(class)),
                    _ => return None,
                }
            }
            b"boolean_operator" => {
                let or = n.all_children().iter().any(|c| c.ty() == b"or");
                let (left, right) = (n.field(b"left")?, n.field(b"right")?);
                if !or {
                    return None;
                }
                let mut all = Vec::new();
                for side in [left, right] {
                    if unwrap_parens(side).ty() != b"none" {
                        all.push(self.expr(scope, side, depth + 1)?);
                    }
                }
                any(all)?
            }
            b"conditional_expression" => {
                let [value, _, other] = parts(n)[..] else {
                    return None;
                };
                let mut all = Vec::new();
                for side in [value, other] {
                    if unwrap_parens(side).ty() != b"none" {
                        all.push(self.expr(scope, side, depth + 1)?);
                    }
                }
                any(all)?
            }
            b"call" => self.called(scope, n, depth)?,
            _ => return None,
        };
        (found.size() <= EXPR_SIZE).then_some(found)
    }

    // Accept either import spelling, including aliases, only while the
    // imported name has a single binding.
    fn typing_cast(&self, scope: usize, function: Node) -> bool {
        let (name, member) = match function.ty() {
            b"identifier" => (function, Some("cast")),
            b"attribute"
                if function
                    .field(b"attribute")
                    .is_some_and(|n| self.text(n) == "cast") =>
            {
                let Some(object) = function
                    .field(b"object")
                    .filter(|n| is_named(*n, b"identifier"))
                else {
                    return false;
                };
                (object, None)
            }
            _ => return false,
        };
        let local = self.text(name);
        self.binding(scope, local).is_some_and(|home| {
            matches!(&self.scopes[home].binds[local][..],
                [(_, Bind::Import(module, item))] if module == "typing" && item.as_deref() == member)
        })
    }

    fn builtin(&self, scope: usize, n: Node, depth: usize) -> Option<&str> {
        let (module, name) = self.origin(scope, n, depth)?;
        (module == "builtins").then_some(name)
    }

    // Follow a single unambiguous binding, including imports and aliases.
    // A wildcard import can hide an otherwise free builtin.
    fn origin(&self, scope: usize, n: Node, depth: usize) -> Option<(&str, &str)> {
        match self.reference(scope, n, depth)? {
            Reference::Known(module, name) => Some((module, name)),
            Reference::Uncertain(_) => None,
        }
    }

    fn reference(&self, scope: usize, n: Node, depth: usize) -> Option<Reference<'_>> {
        if depth > EXPR_DEPTH {
            return None;
        }
        let (local, member) = self.reference_parts(scope, n)?;
        self.reference_name(scope, local, member, unwrap_parens(n).start(), depth)
    }

    fn reference_parts(&self, scope: usize, n: Node) -> Option<(&'t str, Option<&'t str>)> {
        let n = unwrap_parens(n);
        let (local, member) = match n.ty() {
            b"identifier" => (self.text(n), None),
            b"attribute"
                if !self.replaced(scope, n)
                    && !self.scopes[0].assigned.contains(&self.attribute_path(n)) =>
            {
                let module = unwrap_parens(n.field(b"object")?);
                if !is_named(module, b"identifier") {
                    return None;
                }
                (self.text(module), Some(self.text(n.field(b"attribute")?)))
            }
            _ => return None,
        };
        Some((local, member))
    }

    fn wildcard_uncertain(&self, home: usize) -> bool {
        home == 0 && !self.stars.is_empty()
    }

    fn free_reference(&self, local: &'t str, member: Option<&'t str>) -> Option<Reference<'_>> {
        if self.stars.is_empty() {
            member
                .is_none()
                .then_some(Reference::Known("builtins", local))
        } else {
            Some(Reference::Uncertain(member.unwrap_or(local)))
        }
    }

    fn reference_name(
        &self,
        scope: usize,
        local: &'t str,
        member: Option<&'t str>,
        position: usize,
        depth: usize,
    ) -> Option<Reference<'_>> {
        let Some(home) = self.binding(scope, local) else {
            return self.free_reference(local, member);
        };
        let binds = &self.scopes[home].binds[local];
        let [(at, bind)] = &binds[..] else {
            return Some(Reference::Uncertain(member.unwrap_or(local)));
        };
        let source = match bind {
            Bind::Import(..) => bind.import_reference(member),
            Bind::Value(value) if member.is_none() => self.reference(home, *value, depth + 1),
            Bind::Unknown | Bind::Parameter(_) => {
                Some(Reference::Uncertain(member.unwrap_or(local)))
            }
            _ => None,
        };
        // Do not trust module origins under a wildcard import. Keep the
        // potential factory name through aliases, including renamed imports.
        if self.wildcard_uncertain(home) {
            return match source {
                Some(Reference::Known(_, name) | Reference::Uncertain(name)) => {
                    Some(Reference::Uncertain(name))
                }
                // A later local definition cannot have been replaced by the import.
                None if self
                    .star_positions
                    .last()
                    .is_some_and(|star| *star < *at && *at < position) =>
                {
                    None
                }
                None => Some(Reference::Uncertain(member.unwrap_or(local))),
            };
        }
        source
    }

    // A wildcard after this header cannot shadow a free builtin here.
    fn header_builtin(&self, scope: usize, node: Node) -> Option<&str> {
        let node = unwrap_parens(node);
        if !self.stars.is_empty() && node.ty() == b"identifier" {
            let name = self.text(node);
            if self.binding(scope, name).is_none()
                && matches!(
                    self.module_name(scope, name, node.start()),
                    Expr::Captured(_, 0, 0)
                )
            {
                return Some(name);
            }
        }
        self.builtin(scope, node, 0)
    }

    fn bases(&self, id: usize) -> impl Iterator<Item = Node> + '_ {
        let (scope, class) = self.headers[id];
        class
            .field(b"superclasses")
            .map(parts)
            .unwrap_or_default()
            .into_iter()
            .filter(move |b| {
                !matches!(b.ty(), b"keyword_argument" | b"dictionary_splat")
                    && self.header_builtin(scope, *b) != Some("object")
            })
    }

    // Declarations precede workspace linking. To declare a field on the
    // result of super().__new__(cls), every base must be visible here and
    // leave __new__ to object.
    fn inherits_allocator(&self, owner: usize) -> bool {
        let mut classes = vec![owner];
        let mut at = 0;
        while let Some(&id) = classes.get(at) {
            at += 1;
            let (scope, _) = self.headers[id];
            for base in self.bases(id) {
                let name = self.text(unwrap_parens(base));
                let Some(home) = self.binding(scope, name) else {
                    return false;
                };
                let [(_, Bind::Class(Some(parent)))] = self.scopes[home].binds[name][..] else {
                    return false;
                };
                let Some(&body) = self.opened.get(&(self.headers[parent].1.id as usize)) else {
                    return false;
                };
                if self.scopes[body].binds.contains_key("__new__") || classes.len() >= BINDS {
                    return false;
                }
                if !classes.contains(&parent) {
                    classes.push(parent);
                }
            }
        }
        true
    }

    fn allocated_here(&self, owner: usize, value: &Expr) -> bool {
        match value {
            Expr::Of(class) => **class == Expr::Class(owner),
            Expr::New(function, class) if **class == Expr::Class(owner) => {
                matches!(&**function, Expr::Attr(receiver, _) if **receiver == Expr::Super(owner))
                    && self.inherits_allocator(owner)
            }
            _ => false,
        }
    }

    // A straight-line __new__ can return the allocated object through a
    // local alias. Do not extrapolate from one branch or an arbitrary call.
    fn forwarded_allocator(&self, owner: usize, f: Node) -> Option<Member> {
        let scope = *self.opened.get(&(f.id as usize))?;
        let body = parts(f.field(b"body")?);
        let (last, setup) = body.split_last()?;
        if !is_named(*last, b"return_statement")
            || setup.iter().any(|s| !is_named(*s, b"expression_statement"))
        {
            return None;
        }
        let [value] = parts(*last)[..] else {
            return None;
        };
        let value = self.expr(scope, value, 0)?;
        self.allocated_here(owner, &value)
            .then_some(Member::Allocator)
    }

    fn called(&self, scope: usize, n: Node, depth: usize) -> Option<Expr> {
        let function = unwrap_parens(n.field(b"function")?);
        let args = n
            .field(b"arguments")
            .filter(|a| is_named(*a, b"argument_list"))
            .map(parts)
            .unwrap_or_default();
        match (self.builtin(scope, function, 0), &args[..]) {
            (Some("super"), []) => {
                let frame = &self.scopes[scope];
                let (id, _) = frame.method?;
                return frame
                    .binds
                    .values()
                    .any(|binds| matches!(binds[..], [(_, Bind::Own(..))]))
                    .then_some(Expr::Super(id));
            }
            (Some("super"), [class, receiver]) => {
                let id = match self.expr(scope, *class, depth + 1)? {
                    Expr::Class(id) => id,
                    Expr::Name(name) => match &self.scopes[0].binds.get(name.as_str())?[..] {
                        [(_, Bind::Class(id))] => (*id)?,
                        _ => return None,
                    },
                    _ => return None,
                };
                let receiver = match self.expr(scope, *receiver, depth + 1)? {
                    Expr::Of(class) => *class,
                    class => class,
                };
                return (receiver == Expr::Class(id)).then_some(Expr::Super(id));
            }
            (Some("type"), [value]) => {
                return match self.expr(scope, *value, depth + 1)? {
                    Expr::Of(class) => Some(*class),
                    call @ (Expr::Call(_) | Expr::New(..)) => {
                        self.attribute(scope, call, "__class__")
                    }
                    _ => None,
                }
            }
            _ => {}
        }
        if args.len() == 2 && self.typing_cast(scope, function) {
            return self.annotation(scope, args[0], depth + 1);
        }
        if is_named(function, b"attribute") && self.text(function.field(b"attribute")?) == "__new__"
        {
            let allocator = unwrap_parens(function.field(b"object")?);
            if self.assigned_path(scope, allocator, Some("__new__")) {
                return None;
            }
            if self.builtin(scope, allocator, 0) == Some("object") {
                return Some(self.expr(scope, *args.first()?, depth + 1)?.instance());
            }
            // Other allocators can override __new__. Keep the argument
            // until lookup can distinguish an override from object.__new__.
            let callee = self.expr(scope, function, depth + 1)?;
            if let Some(class) = args.first().and_then(|a| self.expr(scope, *a, depth + 1)) {
                return Some(Expr::New(Box::new(callee), Box::new(class)));
            }
            return Some(callee.call());
        }
        if self.assigned_path(scope, function, Some("__new__")) {
            return None;
        }
        Some(self.expr(scope, function, depth + 1)?.call())
    }

    // Second pass: each `receiver.name`, and the fields that methods give
    // their own object. Without `wanted` only the latter are read.
    fn accesses(&mut self, root: Node, wanted: Option<&dyn Fn(&str) -> bool>) -> Vec<Site> {
        let mut sites = Vec::new();
        let mut targets = Vec::new();
        let mut stack = vec![(root, 0usize, Operation::Read)];
        while let Some((n, mut scope, op)) = stack.pop() {
            let ty = n.ty();
            if !matches!(op, Operation::Read) {
                if let Some(child) = op.child(n) {
                    stack.extend(parts(n).into_iter().rev().map(|c| (c, scope, child)));
                    continue;
                }
            }
            match ty {
                b"attribute" => {
                    let (Some(object), Some(attribute)) =
                        (n.field(b"object"), n.field(b"attribute"))
                    else {
                        continue;
                    };
                    let name = self.text(attribute);
                    let base = unwrap_parens(object);
                    if is_named(base, b"identifier")
                        && !matches!(op, Operation::Read | Operation::Delete)
                    {
                        self.declare(scope, n, base, attribute, op);
                    }
                    if let Some(access) = op
                        .access()
                        .filter(|_| wanted.is_some_and(|wanted| wanted(name)))
                    {
                        if let Some(receiver) = self.expr(scope, object, 0) {
                            sites.push(Site {
                                receiver,
                                source: self.source(scope, object),
                                object: object.start()..object.end(),
                                name: attribute.start()..attribute.end(),
                                class: self.class_of(scope, name),
                                access,
                            });
                        }
                    }
                    stack.push((object, scope, Operation::Read));
                    continue;
                }
                b"assignment" | b"augmented_assignment" => {
                    let last = assignment_chain(n, &mut targets);
                    let operation = Operation::assignment(last);
                    stack.extend(last.field(b"right").map(|r| (r, scope, Operation::Read)));
                    // Local variable annotations supply types but their
                    // expressions do not run in a function body.
                    if !matches!(self.scopes[scope].kind, Level::Function) {
                        stack.extend(last.field(b"type").map(|ty| (ty, scope, Operation::Read)));
                    }
                    stack.extend(
                        targets
                            .iter()
                            .rev()
                            .map(|&(_, left)| (left, scope, operation)),
                    );
                    continue;
                }
                b"for_statement" | b"for_in_clause" => {
                    let left = n.field(b"left");
                    for c in n.children().into_iter().rev() {
                        let target = left.is_some_and(|l| l.id == c.id);
                        let op = if target {
                            Operation::STORE
                        } else {
                            Operation::Read
                        };
                        stack.push((c, scope, op));
                    }
                    continue;
                }
                b"as_pattern_target" | b"delete_statement" => {
                    let target = if ty == b"delete_statement" {
                        Operation::Delete
                    } else {
                        Operation::STORE
                    };
                    stack.extend(parts(n).into_iter().rev().map(|c| (c, scope, target)));
                    continue;
                }
                b"case_pattern" => {
                    // `case Color.RED` compares with the member.
                    if let [name] = parts(n)[..] {
                        if is_named(name, b"dotted_name") {
                            self.dotted(scope, name, wanted, &mut sites);
                            continue;
                        }
                    }
                }
                b"union_pattern" | b"tuple_pattern" => {
                    for name in parts(n) {
                        if is_named(name, b"dotted_name") {
                            self.dotted(scope, name, wanted, &mut sites);
                        }
                    }
                }
                b"import_statement" | b"import_from_statement" | b"string" => {
                    // An interpolation in an f-string is code.
                    if ty == b"string" {
                        stack.extend(
                            parts(n)
                                .into_iter()
                                .rev()
                                .filter(|c| is_named(*c, b"interpolation"))
                                .map(|c| (c, scope, Operation::Read)),
                        );
                    }
                    continue;
                }
                b"class_definition" | b"function_definition" | b"lambda" => {
                    let outer = scope;
                    scope = *self.opened.get(&(n.id as usize)).unwrap_or(&scope);
                    let body = n.field(b"body");
                    for c in n.children().into_iter().rev() {
                        let inside = body.is_some_and(|b| b.id == c.id);
                        let at = if inside { scope } else { outer };
                        stack.push((c, at, Operation::Read));
                    }
                    continue;
                }
                b"list_comprehension"
                | b"set_comprehension"
                | b"dictionary_comprehension"
                | b"generator_expression" => {
                    scope = *self.opened.get(&(n.id as usize)).unwrap_or(&scope);
                }
                _ => {}
            }
            stack.extend(
                n.children()
                    .into_iter()
                    .rev()
                    .map(|c| (c, scope, Operation::Read)),
            );
        }
        sites
    }

    fn dotted(
        &self,
        scope: usize,
        name: Node,
        wanted: Option<&dyn Fn(&str) -> bool>,
        sites: &mut Vec<Site>,
    ) {
        let names = parts(name);
        let [first, middle @ .., last] = &names[..] else {
            return;
        };
        if !wanted.is_some_and(|wanted| wanted(self.text(*last))) {
            return;
        }
        let Some(mut receiver) = self.expr(scope, *first, 0) else {
            return;
        };
        for part in middle.iter().take(EXPR_DEPTH) {
            let Some(next) = self.attribute(scope, receiver, self.text(*part)) else {
                return;
            };
            receiver = next;
        }
        let end = middle.last().unwrap_or(first).end();
        sites.push(Site {
            receiver,
            source: Receiver::Other,
            object: name.start()..end,
            name: last.start()..last.end(),
            class: self.class_of(scope, self.text(*last)),
            access: Access::Read,
        });
    }

    fn source(&self, scope: usize, object: Node) -> Receiver {
        if !is_named(object, b"identifier") {
            return Receiver::Other;
        }
        let name = self.text(object);
        let Some(home) = self.binding(scope, name) else {
            return Receiver::Other;
        };
        match self.scopes[home].binds[name][..] {
            [(_, Bind::Own(..))] => Receiver::Own,
            [(_, Bind::Parameter(_)), ..] => Receiver::Parameter,
            _ => Receiver::Other,
        }
    }

    // `self.name = ...` in a method declares a field of the class.
    fn declare(&mut self, scope: usize, n: Node, object: Node, attribute: Node, op: Operation) {
        // Every object has these.
        if matches!(self.text(attribute), "__class__" | "__dict__") {
            return;
        }
        let name = self.text(object);
        let Some(home) = self.binding(scope, name) else {
            return;
        };
        let Some((owner, origin)) = self.scopes[home].method else {
            return;
        };
        // The receiver is the method's own object: never rebound, and in
        // `__new__` the object it creates.
        let own = self
            .variable(scope, name, object.start(), 0)
            .is_some_and(|value| value == Expr::Class(owner) || self.allocated_here(owner, &value));
        if !own {
            return;
        }
        // Code in a nested function runs at another time.
        let origin = if self.holder(scope) == home {
            origin
        } else {
            Origin::Method
        };
        // `__name` in a class within the method belongs to that class.
        let inner = self.class_of(scope, self.text(attribute));
        if inner.is_some_and(|class| class != owner) {
            return;
        }
        let (annotation, value) = match op {
            Operation::Annotate(ty) => (Some(ty), None),
            Operation::Assign { annotation, value } => (annotation, value),
            Operation::Augment => {
                // An in-place operator can return a different object.
                let name = self.text(attribute).to_owned();
                self.classes[owner].updates.insert(name);
                return;
            }
            Operation::Read | Operation::Delete => return,
        };
        let given = match (annotation, value.map(unwrap_parens)) {
            (Some(ty), _) => Given::Annotated(ty, scope),
            (None, Some(v)) if v.ty() == b"none" => Given::Neutral,
            (None, Some(v)) => Given::Value(v, scope),
            _ => Given::Unknown,
        };
        let declared = Declared {
            origin,
            name: attribute.start()..attribute.end(),
            span: n.start()..annotation.map_or(n.end(), |a| a.end()),
            ty: annotation.map(|a| a.start()..a.end()),
        };
        let name = self.text(attribute);
        self.declared.push((owner, name, declared, given));
    }

    // What each top-level name of the module is bound to.
    fn module(&self) -> HashMap<String, Vec<ModuleBinding>> {
        let mut out = HashMap::new();
        for (name, binds) in &self.scopes[0].binds {
            if binds.len() > BINDS {
                out.insert(
                    (*name).to_owned(),
                    vec![ModuleBinding {
                        value: Bound::Value(None),
                        preceding_stars: self.stars.len(),
                        direct: false,
                    }],
                );
                continue;
            }
            let bounds = binds
                .iter()
                .filter_map(|(at, bind)| {
                    let value = match bind {
                        Bind::Class(Some(id)) => Bound::Class(*id),
                        Bind::Function(f) => Bound::Function(self.result(*f, 0)),
                        Bind::Import(module, member) => {
                            Bound::Import(module.clone(), member.clone())
                        }
                        Bind::Annotated(ty) => Bound::Value(self.annotation(0, *ty, 0)),
                        Bind::Value(value) => Bound::Value(self.assigned(0, name, *value, 0)),
                        Bind::Neutral if self.stars.is_empty() => return None,
                        _ => Bound::Value(None),
                    };
                    Some(ModuleBinding {
                        value,
                        preceding_stars: self.star_positions.partition_point(|star| star < at),
                        direct: self.direct.contains(at) && !matches!(bind, Bind::Unknown),
                    })
                })
                .collect();
            out.insert((*name).to_owned(), bounds);
        }
        out
    }

    fn metaclass(&self, id: usize) -> Metaclass {
        let (scope, class) = self.headers[id];
        let mut meta = Metaclass::Inherited;
        for arg in class.field(b"superclasses").map(parts).unwrap_or_default() {
            if arg.ty() == b"dictionary_splat" {
                return Metaclass::Unknown;
            }
            if arg.ty() == b"keyword_argument"
                && arg
                    .field(b"name")
                    .is_some_and(|name| self.text(name) == "metaclass")
            {
                let Some(value) = arg.field(b"value") else {
                    return Metaclass::Unknown;
                };
                if self.header_builtin(scope, value) != Some("type") {
                    meta = match self.expr(scope, value, 0) {
                        Some(expr) => Metaclass::Explicit(expr),
                        None => Metaclass::Unknown,
                    };
                }
            }
        }
        meta
    }

    // Before workspace linking, a wildcard might still replace the base.
    // A later wildcard cannot change a class header already evaluated.
    fn local_base(
        &self,
        module: &HashMap<String, Vec<ModuleBinding>>,
        base: &Expr,
    ) -> Option<usize> {
        let (name, count, stars) = match base {
            Expr::Generic(inner) => return self.local_base(module, inner),
            Expr::Class(id) => return Some(*id),
            Expr::Name(name) => (name, module.get(name)?.len(), self.stars.len()),
            Expr::Captured(name, count, stars) => (name, *count, *stars),
            _ => return None,
        };
        let (bounds, pending) =
            ModuleBinding::visible(module.get(name)?, count, stars, !self.stars.is_empty())?;
        match bounds {
            [ModuleBinding {
                value: Bound::Class(id),
                ..
            }] if pending.is_empty() => Some(*id),
            _ => None,
        }
    }

    // Whether a class of this file that `class` is based on has the
    // attribute `member` sets, `name`.
    fn inherited(
        &self,
        members: &[HashMap<String, Member>],
        module: &HashMap<String, Vec<ModuleBinding>>,
        class: usize,
        name: &str,
        member: &Member,
    ) -> bool {
        if private(name) {
            return false;
        }
        let mut seen = vec![class];
        let mut next = 0;
        while let Some(&at) = seen.get(next) {
            next += 1;
            for base in self.classes[at].bases.iter().flatten() {
                let Some(id) = self.local_base(module, base) else {
                    continue;
                };
                if seen.len() >= BINDS || seen.contains(&id) {
                    continue;
                }
                if members[id]
                    .get(name)
                    .is_some_and(|base| member.yields(base))
                {
                    return true;
                }
                seen.push(id);
            }
        }
        false
    }

    // Third pass: one member per class and name.
    fn finish(&mut self, module: &HashMap<String, Vec<ModuleBinding>>) {
        for id in 0..self.classes.len() {
            let (scope, _) = self.headers[id];
            self.classes[id].metaclass = self.metaclass(id);
            self.classes[id].bases = self
                .bases(id)
                .map(|b| {
                    if self.header_builtin(scope, b) == Some("type") {
                        Some(Expr::BuiltinType)
                    } else {
                        self.expr(scope, b, 0)
                    }
                })
                .collect();
        }
        let mut members: Vec<HashMap<String, Member>> = Vec::new();
        members.resize_with(self.classes.len(), HashMap::new);
        for (owner, name, member) in std::mem::take(&mut self.others) {
            members[owner].insert(name.to_owned(), member);
        }
        for &(owner, name, n, kind) in &self.results {
            // Only a setter or deleter preserves the preceding getter.
            let result = match kind {
                Decoration::Accessor => continue,
                Decoration::Unknown => None,
                _ => self.return_type(n, 0),
            };
            let member = if matches!(kind, Decoration::Property | Decoration::CachedProperty) {
                Member::Property(result)
            } else if name == "__new__"
                && kind == Decoration::Class
                && n.field(b"return_type").is_none()
                && !n.all_children().first().is_some_and(|c| c.ty() == b"async")
            {
                self.forwarded_allocator(owner, n)
                    .unwrap_or(Member::Method(None))
            } else {
                Member::Method(result)
            };
            members[owner].insert(name.to_owned(), member);
        }
        // Every assignment of a field: the best declaration, and the class
        // all values share.
        let mut fields: HashMap<(usize, &str), (Declared, Vec<Option<Expr>>, Option<Expr>, bool)> =
            HashMap::new();
        for (owner, name, declared, given) in &self.declared {
            if members[*owner].contains_key(*name) {
                continue;
            }
            let mut fixed = None;
            let value = match given {
                Given::Annotated(ty, scope) | Given::AnnotationOnly(ty, scope) => {
                    fixed = self.annotation(*scope, *ty, 0);
                    // An annotation this cannot read hides nothing else.
                    Some(fixed.clone())
                }
                Given::Value(v, scope) => Some(self.expr(*scope, *v, 0)),
                Given::Neutral => None,
                Given::Unknown => Some(None),
            };
            let entry = fields
                .entry((*owner, *name))
                .or_insert_with(|| (declared.clone(), Vec::new(), None, false));
            entry.3 |=
                declared.origin == Origin::Class && !matches!(given, Given::AnnotationOnly(..));
            if (declared.origin, declared.name.start) < (entry.0.origin, entry.0.name.start) {
                entry.0 = declared.clone();
            }
            if entry.1.len() < EXPR_DEPTH {
                entry.1.extend(value);
            } else if value.is_some() {
                // A bounded prefix cannot establish agreement for the field.
                entry.1[0] = None;
            }
            entry.2 = entry.2.take().or(fixed);
        }
        let mut order: Vec<_> = fields.into_iter().collect();
        order.sort_by_key(|(key, (declared, ..))| (key.0, declared.name.start));
        let mut declarations = Vec::new();
        for ((owner, name), (declared, values, fixed, class_value)) in order {
            let annotated = fixed.is_some();
            let neutral = values.is_empty();
            let value = fixed.or_else(|| {
                if self.classes[owner].updates.contains(name) {
                    return None;
                }
                any(values.into_iter().collect::<Option<Vec<_>>>()?)
            });
            members[owner].insert(
                name.to_owned(),
                Member::Field {
                    origin: declared.origin,
                    class_value,
                    neutral,
                    explicit: declared.origin == Origin::Class || declared.ty.is_some(),
                    value,
                    annotated,
                },
            );
            declarations.push((owner, name, declared));
        }
        // Coalesce declarations only. The subclass assignments still
        // constrain the inherited value and belong in the field stamp.
        for (owner, name, declared) in declarations {
            if members[owner]
                .get(name)
                .is_some_and(|member| self.inherited(&members, module, owner, name, member))
            {
                continue;
            }
            self.classes[owner].fields.push((name.to_owned(), declared));
        }
        for (class, members) in self.classes.iter_mut().zip(members) {
            class.members = members;
        }
    }
}

fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || unicode_ident::is_xid_start(c))
        && chars.all(unicode_ident::is_xid_continue)
}

// One value for several, dropping repeats.
fn any(mut values: Vec<Expr>) -> Option<Expr> {
    let mut distinct = Vec::new();
    for value in values.drain(..) {
        if !distinct.contains(&value) {
            distinct.push(value);
        }
    }
    if distinct.len() > 1 {
        return (distinct.len() <= EXPR_DEPTH).then_some(Expr::Any(distinct));
    }
    distinct.pop()
}
