//! Calls of JavaScript, TypeScript and Python resolved from the syntax
//! tree: each call's callee is evaluated from the bindings, declared types
//! and expressions `syntax::value_sites` reads, across the files imports
//! lead to. A call gives an edge only when the evaluation ends in exactly
//! one declaration of the repository. Every value that is not certain, such
//! as an untyped parameter, a name with writes that disagree or a class with
//! a base outside the repository, evaluates to `Unknown` and gives none.
use super::*;
use crate::syntax::value_sites::{
    Added, Base, Binding, Class, ClassKind, Expr, Facts, Id, Member, Origin, Scope, Spans, Type,
    TypeDeclaration, Value, KEY,
};
use std::rc::Rc;

mod library;

/// How far one evaluation nests, which bounds its stack.
const NESTED: usize = 48;
/// How many expressions one call's evaluation may visit.
const STEPS: usize = 4_000;
/// Facts kept between files, counted in expressions.
const KEPT: usize = 4_000_000;

/// How many parts a value can have, and how many values one of several.
const PARTS: usize = 256;
const CHOICES: usize = 8;
/// How many writes of one name a scope can have before what it holds is
/// left unknown, which bounds what each read of it costs.
const WRITES: usize = 256;
/// How many classes a member is looked up through, and how many bases of
/// one class are ordered.
const LINEAGE: usize = 64;
const BASES: usize = 16;

type Place = (usize, Id);

/// The values of an expression as far as calls need them.
#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    /// `null`, `undefined` or `None`, on which no method runs.
    Nothing,
    Text,
    Plain,
    Object(Place),
    Class(Place),
    /// `this` or `self` in the methods of a class, and what `cls` or the
    /// `this` of a static method names. A caller has its receiver's class
    /// for them (see `Evaluation::seen`).
    This(Place),
    ThisClass(Place),
    List(Rc<Ty>),
    /// A JavaScript `Set`, whose keys are its values.
    Set(Rc<Ty>),
    Tuple(Rc<Vec<Ty>>),
    /// Keys and values.
    Map(Rc<(Ty, Ty)>),
    /// A TypeScript `Record`, by its values.
    Record(Rc<Ty>),
    Promise(Rc<Ty>),
    /// A context manager, by what entering it gives.
    Context(Rc<Ty>),
    /// A declared function, with the class instance it is read from.
    Function(Place, Option<Receiver>),
    /// A value of a function type: parameters and result.
    Callable(Rc<(Vec<Ty>, Ty)>),
    Module(usize),
    /// A standard library module, or a name of one or of the language.
    Library(Rc<str>),
    Global(Rc<str>),
    /// A method of a value of the language's own types.
    Method(Rc<(Ty, String)>),
    Or(Rc<Vec<Ty>>),
}

/// The class a member is read from, and whether by `this` or `self`, whose
/// class can be a subclass.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Receiver {
    class: Place,
    own: bool,
}

impl Ty {
    /// The class this is an instance of.
    fn instance_of(&self) -> Option<Place> {
        match self {
            Self::Object(class) | Self::This(class) => Some(*class),
            _ => None,
        }
    }

    /// The class this is.
    fn class(&self) -> Option<Place> {
        match self {
            Self::Class(class) | Self::ThisClass(class) => Some(*class),
            _ => None,
        }
    }

    /// The class of an instance, or an instance of a class.
    fn turned(&self) -> Self {
        match *self {
            Self::Object(class) => Self::Class(class),
            Self::This(class) => Self::ThisClass(class),
            Self::Class(class) => Self::Object(class),
            Self::ThisClass(class) => Self::This(class),
            _ => Self::Unknown,
        }
    }

    /// Whether a `this` is in it.
    fn has_this(&self) -> bool {
        match self {
            Self::This(_) | Self::ThisClass(_) => true,
            Self::Function(_, held) => held.is_some_and(|r| r.own),
            Self::List(t)
            | Self::Set(t)
            | Self::Record(t)
            | Self::Promise(t)
            | Self::Context(t) => t.has_this(),
            Self::Tuple(items) | Self::Or(items) => items.iter().any(Self::has_this),
            Self::Map(entry) => entry.0.has_this() || entry.1.has_this(),
            Self::Callable(f) => f.0.iter().any(Self::has_this) || f.1.has_this(),
            Self::Method(m) => m.0.has_this(),
            _ => false,
        }
    }

    fn list(item: Ty) -> Self {
        Self::List(Rc::new(item)).bounded()
    }
    fn set(item: Ty) -> Self {
        Self::Set(Rc::new(item)).bounded()
    }
    fn tuple(items: Vec<Ty>) -> Self {
        Self::Tuple(Rc::new(items)).bounded()
    }
    fn map(key: Ty, value: Ty) -> Self {
        Self::Map(Rc::new((key, value))).bounded()
    }
    fn record(value: Ty) -> Self {
        Self::Record(Rc::new(value)).bounded()
    }
    fn context(value: Ty) -> Self {
        Self::Context(Rc::new(value)).bounded()
    }
    fn callable(params: Vec<Ty>, result: Ty) -> Self {
        Self::Callable(Rc::new((params, result))).bounded()
    }

    /// The value, or `Unknown` for one of more than `PARTS` parts. Values
    /// share their parts, so one written in a few lines can stand for a
    /// tree too large to walk.
    fn bounded(self) -> Self {
        let mut left = PARTS;
        if self.fits(&mut left) {
            self
        } else {
            Self::Unknown
        }
    }

    fn fits(&self, left: &mut usize) -> bool {
        let Some(rest) = left.checked_sub(1) else {
            return false;
        };
        *left = rest;
        match self {
            Self::List(t)
            | Self::Set(t)
            | Self::Record(t)
            | Self::Promise(t)
            | Self::Context(t) => t.fits(left),
            Self::Tuple(items) | Self::Or(items) => items.iter().all(|t| t.fits(left)),
            Self::Map(entry) => entry.0.fits(left) && entry.1.fits(left),
            Self::Callable(f) => f.0.iter().all(|t| t.fits(left)) && f.1.fits(left),
            Self::Method(m) => m.0.fits(left),
            _ => true,
        }
    }

    /// The value once code has added elements of any type to it.
    fn grown(&self) -> Self {
        self.every(|t| match t {
            Self::List(_) => Self::list(Self::Unknown),
            Self::Set(_) => Self::set(Self::Unknown),
            Self::Map(_) => Self::map(Self::Unknown, Self::Unknown),
            Self::Record(_) => Self::record(Self::Unknown),
            Self::Tuple(items) => Self::tuple(items.iter().map(Self::grown).collect()),
            other => other.clone(),
        })
    }
    fn promise(value: Ty) -> Self {
        match value {
            Self::Promise(_) => value,
            value => Self::Promise(Rc::new(value)).bounded(),
        }
    }
    fn method(on: Ty, name: &str) -> Self {
        Self::Method(Rc::new((on, name.to_owned()))).bounded()
    }

    /// Any one of `items`. What is not known of one is not known of all.
    fn any(items: impl IntoIterator<Item = Ty>) -> Self {
        let mut found: Vec<Ty> = Vec::new();
        for item in items {
            let parts = match item {
                Self::Unknown => return Self::Unknown,
                Self::Nothing => continue,
                Self::Or(parts) => parts.to_vec(),
                other => vec![other],
            };
            for part in parts {
                if let Self::List(new) = &part {
                    if let Some(Self::List(old)) =
                        found.iter_mut().find(|t| matches!(t, Self::List(_)))
                    {
                        let both = Self::any([(**old).clone(), (**new).clone()]);
                        *old = Rc::new(both);
                        continue;
                    }
                }
                if !found.contains(&part) {
                    if found.len() == CHOICES {
                        return Self::Unknown;
                    }
                    found.push(part);
                }
            }
        }
        match found.len() {
            0 => Self::Nothing,
            1 => found.remove(0),
            _ => Self::Or(Rc::new(found)).bounded(),
        }
    }

    /// The values this can be.
    fn parts(&self) -> &[Ty] {
        match self {
            Self::Or(parts) => parts,
            one => std::slice::from_ref(one),
        }
    }

    /// The one declared function this is, on whichever class it is read
    /// from: a subclass that does not override a method has its base's.
    fn function(&self) -> Option<Place> {
        let mut found = self.parts().iter().map(|part| match part {
            Self::Function(at, _) => Some(*at),
            _ => None,
        });
        let first = found.next().flatten()?;
        found.all(|at| at == Some(first)).then_some(first)
    }

    /// What `each` makes of every value this can be.
    fn every(&self, mut each: impl FnMut(&Ty) -> Ty) -> Self {
        match self {
            Self::Or(parts) => Self::any(parts.iter().map(each)),
            Self::Nothing => Self::Nothing,
            one => each(one),
        }
    }
}

/// The facts and results shared by the files of one snapshot.
#[derive(Default)]
pub(in crate::edges) struct Values {
    facts: HashMap<usize, Option<Rc<Facts>>>,
    exprs: HashMap<Place, Ty>,
    lineages: HashMap<Place, Lineage>,
    symbols: HashMap<usize, Rc<Spans>>,
    weight: usize,
}

/// The classes a member is looked up in, in order. None stands for one
/// outside the repository, past which nothing is certain.
type Lineage = Rc<Vec<Option<Place>>>;

enum Found {
    Member(Place),
    Missing,
    Unknown,
}

struct Evaluation<'c, 'a> {
    calls: &'c Calls<'a>,
    active: HashSet<Place>,
    /// A result that rests on an unfinished one, or on an exhausted
    /// budget, holds for this evaluation only.
    partial: bool,
    depth: usize,
    steps: usize,
    /// While what code adds to a collection is evaluated.
    adding: bool,
}

impl<'a> Calls<'a> {
    fn evaluation(&self) -> Evaluation<'_, 'a> {
        if self.values.borrow().weight > KEPT {
            *self.values.borrow_mut() = Values::default();
        }
        Evaluation {
            calls: self,
            active: HashSet::new(),
            partial: false,
            depth: 0,
            steps: 0,
            adding: false,
        }
    }

    /// Whether the values of this file show that the call whose arguments
    /// open at `at` never runs `method`: another write or
    /// type test decides what its receiver is there.
    pub(super) fn overruled(&self, at: usize, method: &Symbol) -> bool {
        if !matches!(
            self.source.language.as_str(),
            "JavaScript" | "TypeScript" | "Python"
        ) {
            return false;
        }
        let decided = self.decided.get_or_init(|| self.value_methods());
        decided
            .get(&at)
            .is_some_and(|methods| !methods.contains(&method.id))
    }

    // The methods each call on a name can run, by where its arguments open,
    // for the calls whose every receiver is known.
    fn value_methods(&self) -> HashMap<usize, Vec<String>> {
        let mut found = HashMap::new();
        let Some(file) = self.modules.index(&self.source.path) else {
            return found;
        };
        let mut evaluation = self.evaluation();
        let Some(facts) = evaluation.facts(file) else {
            return found;
        };
        for call in &facts.calls {
            let Expr::Member(object, name) = &facts.exprs[call.callee] else {
                continue;
            };
            if !matches!(facts.exprs[*object], Expr::Name { .. }) {
                continue;
            }
            evaluation.steps = 0;
            evaluation.partial = false;
            let callee = evaluation.expr(file, call.callee);
            let mut methods = Vec::new();
            for part in callee.parts() {
                let method = match part {
                    // An abstract method stands for those that implement it.
                    Ty::Function(at, held)
                        if !evaluation.bodyless(*at)
                            && !evaluation.rewritten(&facts, file, name, *held) =>
                    {
                        evaluation.function_symbol(*at)
                    }
                    _ => None,
                };
                let Some(method) = method else {
                    methods.clear();
                    break;
                };
                methods.push(method.id.clone());
            }
            let rest = self.source.content.get(call.name.end..).unwrap_or_default();
            let space = rest.iter().take_while(|b| b.is_ascii_whitespace()).count();
            // A name some class computes can replace the method everywhere.
            let object = evaluation.expr(file, *object);
            let replaced = methods.is_empty()
                && !object.parts().is_empty()
                && object.parts().iter().all(|o| evaluation.replaces(o, name));
            if methods.is_empty() && !replaced
                || rest.get(space) != Some(&b'(')
                || evaluation.narrowed(
                    &facts,
                    file,
                    call.callee,
                    call.name.start,
                    callee.function(),
                )
            {
                continue;
            }
            found.insert(call.name.end + space, methods);
        }
        found
    }

    /// Emit the calls the values of this file decide. The stream keeps the
    /// first relation of a kind between two symbols, so those the other
    /// passes resolve stay as they are.
    pub(in crate::edges) fn value_calls(
        &self,
        index: &Index<'_>,
        known: &std::cell::RefCell<HashSet<(String, String)>>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some(file) = self.modules.index(&self.source.path) else {
            return;
        };
        let mut evaluation = self.evaluation();
        let Some(facts) = evaluation.facts(file) else {
            return;
        };
        let python = self.source.language == "Python";
        let owners = Owners {
            symbols: &self.source.symbols,
            spans: symbol_spans(&self.source.symbols),
            headers: Spans::new(facts.headers.iter().map(|h| h.0.clone())),
            decorators: Spans::new(facts.class_decorators.iter().map(|d| d.0.clone())),
        };
        // The pairs these calls add, whose later sites are recorded too.
        let mut own = HashSet::new();
        for call in &facts.calls {
            evaluation.steps = 0;
            evaluation.partial = false;
            let bare = matches!(facts.exprs[call.callee], Expr::Name { .. });
            let callee = evaluation.expr(file, call.callee);
            let function = callee.function();
            let to = match &callee {
                _ if function.is_some() => function.and_then(|at| evaluation.function_symbol(at)),
                Ty::Class(at) | Ty::ThisClass(at) if call.constructs => {
                    evaluation.class_symbol(*at)
                }
                _ => None,
            };
            let Some(to) = to else { continue };
            if let Expr::Member(_, m) = &facts.exprs[call.callee] {
                // This file gives the member another value than its class does.
                if callee.parts().iter().any(|part| {
                    matches!(part, Ty::Function(_, held)
                        if evaluation.rewritten(&facts, file, m, *held))
                }) {
                    continue;
                }
            }
            if !bare && evaluation.narrowed(&facts, file, call.callee, call.name.start, function) {
                continue;
            }
            let Some(from) = owners.of(&facts, call.name.start, python) else {
                continue;
            };
            let caller = from.map_or(self.source.id.as_str(), |f| f.id.as_str());
            if caller == to.id {
                continue;
            }
            let pair = (caller.to_owned(), to.id.clone());
            let repeated = own.contains(&pair);
            if !repeated && known.borrow().contains(&pair) {
                continue;
            }
            own.insert(pair);
            let local = to.file_path == self.source.path;
            // A name can also hold a method read from a value.
            let bare = bare && to.kind != "method";
            let module = match &facts.exprs[call.callee] {
                Expr::Member(object, _) => {
                    matches!(evaluation.expr(file, *object), Ty::Module(_))
                }
                _ => false,
            };
            let (confidence, reason, resolution) = if bare && local {
                (
                    0.92,
                    "call bound to a same-file declaration by scope",
                    "exact",
                )
            } else if bare || module {
                (
                    0.86,
                    "call bound through its import by scope",
                    "import_resolved",
                )
            } else {
                (
                    0.85,
                    "receiver type evaluated from the syntax tree",
                    "type_inferred",
                )
            };
            let file_symbol;
            let caller = match from {
                Some(from) => from,
                None => {
                    file_symbol = Symbol {
                        id: self.source.id.clone(),
                        ..Default::default()
                    };
                    &file_symbol
                }
            };
            let scope = if local { "file" } else { "module" };
            let mut edge = resolved_call(caller, to, confidence, reason, scope, resolution);
            let name = self
                .source
                .content
                .get(call.name.clone())
                .and_then(|n| std::str::from_utf8(n).ok())
                .unwrap_or(&to.name);
            self.call_site(&mut edge, from, name);
            if is_type(to) {
                edge.kind = "CONSTRUCTS".into();
                // The code that runs may be an inherited initializer.
                if let (Some(from), Some((init, true))) =
                    (from.filter(|_| python), index.lookup(&to.id, "__init__"))
                {
                    let pair = (from.id.clone(), init.id.clone());
                    if init.id != from.id && !known.borrow().contains(&pair) {
                        let mut call = resolved_call(
                            from,
                            init,
                            0.82,
                            "class construction resolved to inherited Python initializer",
                            if init.file_path == from.file_path {
                                "file"
                            } else {
                                "module"
                            },
                            "type_inferred",
                        );
                        call.evidence = edge.evidence.clone();
                        emit(call);
                    }
                }
            }
            if let Some(sites) = self.sites {
                sites.token(&edge, name, call.name.start);
            }
            if !repeated {
                emit(edge);
            }
        }
    }
}

fn symbol_spans(symbols: &[Symbol]) -> Spans {
    Spans::new(
        symbols
            .iter()
            .map(|s| s.source_start_byte..s.source_end_byte),
    )
}

fn size(s: &Symbol) -> usize {
    s.source_end_byte.saturating_sub(s.source_start_byte)
}

/// Which declaration of a file each offset belongs to.
struct Owners<'s> {
    symbols: &'s [Symbol],
    spans: Spans,
    headers: Spans,
    decorators: Spans,
}

impl<'s> Owners<'s> {
    /// The smallest symbol around `at` that `keep` accepts.
    fn smallest(&self, at: usize, keep: impl Fn(&Symbol) -> bool) -> Option<&'s Symbol> {
        self.spans
            .around(at)
            .filter(|&i| keep(&self.symbols[i]))
            .min_by_key(|&i| (size(&self.symbols[i]), i))
            .map(|i| &self.symbols[i])
    }

    /// The declaration a call at `at` belongs to: `Some(None)` for the file,
    /// None where no declaration that runs owns it.
    fn of(&self, facts: &Facts, at: usize, python: bool) -> Option<Option<&'s Symbol>> {
        let header = self.headers.around(at).next().map(|i| facts.headers[i].1);
        let decorated = self.decorators.around(at).next();
        let decorated = decorated.map(|i| facts.class_decorators[i].1);
        let function = |s: &Symbol| matches!(s.kind.as_str(), "function" | "method");
        let around = |inner: &Symbol| {
            self.smallest(inner.source_start_byte, |s| {
                function(s) && s.id != inner.id && s.source_end_byte >= inner.source_end_byte
            })
        };
        // The defaults of a nested function run in the function around it.
        let defined = header.and_then(|h| self.smallest(h, function));
        let nested = defined.filter(|d| around(d).is_some());
        let owns =
            |s: &Symbol| !(python && s.kind == "variable") && nested.is_none_or(|d| d.id != s.id);
        let named = decorated.and_then(|d| self.smallest(d, |s| is_type(s) && owns(s)));
        let mut owner = [self.smallest(at, owns), named]
            .into_iter()
            .flatten()
            .min_by_key(|s| size(s));
        if let Some(class) = owner.filter(|s| python && s.kind == "class") {
            // The body of a local class runs in the function around it.
            owner = around(class).or(owner);
        }
        match owner {
            Some(s) if is_type(s) && !(python && s.kind == "class") => None,
            Some(s) if s.kind == "module" || s.kind == "namespace" => None,
            owner => Some(owner),
        }
    }
}

impl<'a> Evaluation<'_, 'a> {
    fn facts(&self, file: usize) -> Option<Rc<Facts>> {
        if let Some(found) = self.calls.values.borrow().facts.get(&file) {
            return found.clone();
        }
        let source = self.calls.modules.file(self.calls.modules.path(file));
        let facts = source.filter(|f| !f.skip).and_then(|f| {
            let modules = self.calls.modules;
            crate::syntax::value_sites::facts(f, modules.scope_timeout_us()).unwrap_or_else(
                |crate::syntax::value_sites::TimedOut| {
                    let mut failures = self.calls.scope_failures.borrow_mut();
                    failures.entry(f.path.clone()).or_insert_with(|| {
                        crate::edges::members::scope_timeout(
                            &f.path,
                            self.calls.scope_timeout,
                            "calls through the values of variables and members",
                        )
                    });
                    None
                },
            )
        });
        let facts = facts.map(Rc::new);
        let mut values = self.calls.values.borrow_mut();
        values.weight += facts.as_ref().map_or(0, |f| f.exprs.len());
        values.facts.insert(file, facts.clone());
        facts
    }

    fn python(&self, file: usize) -> bool {
        self.written_in(file, "Python")
    }

    fn typescript(&self, file: usize) -> bool {
        self.written_in(file, "TypeScript")
    }

    fn written_in(&self, file: usize, language: &str) -> bool {
        self.calls
            .modules
            .file(self.calls.modules.path(file))
            .is_some_and(|f| f.language == language)
    }

    fn symbol(&self, file: usize, name: &str, at: usize, class: bool) -> Option<&'a Symbol> {
        let symbols = self.calls.modules.js_symbols(self.calls.modules.path(file));
        let mut values = self.calls.values.borrow_mut();
        let spans = values
            .symbols
            .entry(file)
            .or_insert_with(|| Rc::new(symbol_spans(symbols)));
        spans
            .around(at)
            .filter(|&i| {
                let s = &symbols[i];
                s.name == name
                    && if class {
                        is_type(s)
                    } else {
                        matches!(s.kind.as_str(), "function" | "method")
                    }
            })
            .min_by_key(|&i| (size(&symbols[i]), i))
            .map(|i| &symbols[i])
    }

    fn function_symbol(&self, (file, id): Place) -> Option<&'a Symbol> {
        let facts = self.facts(file)?;
        let f = &facts.functions[id];
        self.symbol(file, &f.name, f.name_at, false)
    }

    fn class_symbol(&self, (file, id): Place) -> Option<&'a Symbol> {
        let facts = self.facts(file)?;
        let c = &facts.classes[id];
        self.symbol(file, &c.name, c.name_at, true)
    }

    /// Count one step into a value, or refuse it when the budget is spent.
    fn enter(&mut self) -> bool {
        self.steps += 1;
        if self.depth >= NESTED || self.steps > STEPS {
            self.partial = true;
            return false;
        }
        self.depth += 1;
        true
    }

    fn expr(&mut self, file: usize, id: Id) -> Ty {
        let place = (file, id);
        if let Some(found) = self.calls.values.borrow().exprs.get(&place) {
            return found.clone();
        }
        if !self.active.insert(place) {
            self.partial = true;
            return Ty::Unknown;
        }
        let outer = std::mem::take(&mut self.partial);
        let ty = if self.enter() {
            let ty = match self.facts(file) {
                Some(facts) => self.evaluate(&facts, file, id),
                None => Ty::Unknown,
            };
            self.depth -= 1;
            ty
        } else {
            Ty::Unknown
        };
        self.active.remove(&place);
        if !self.partial {
            self.calls
                .values
                .borrow_mut()
                .exprs
                .insert(place, ty.clone());
        }
        self.partial |= outer;
        ty
    }

    fn all(&mut self, file: usize, ids: &[Id]) -> Ty {
        let mut found = Vec::new();
        for &id in ids {
            let ty = self.expr(file, id);
            if ty == Ty::Unknown {
                return ty;
            }
            found.push(ty);
        }
        Ty::any(found)
    }

    fn evaluate(&mut self, facts: &Facts, file: usize, id: Id) -> Ty {
        match &facts.exprs[id] {
            Expr::Unknown | Expr::Super { .. } => Ty::Unknown,
            Expr::Nothing => Ty::Nothing,
            Expr::Text | Expr::Word(_) => Ty::Text,
            Expr::Plain => Ty::Plain,
            Expr::Name { name, scope, at } => self.name(facts, file, name, *scope, Some(*at)),
            Expr::This(class) if facts.classes[*class].kind == ClassKind::Object => {
                Ty::Object((file, *class))
            }
            Expr::This(class) => Ty::This((file, *class)),
            Expr::ThisClass(class) => Ty::ThisClass((file, *class)),
            Expr::Class(class) => Ty::Class((file, *class)),
            Expr::Member(object, name) => {
                if let Expr::Super { class, is_static } = facts.exprs[*object] {
                    return self.inherited((file, class), is_static, name);
                }
                let own = matches!(facts.exprs[*object], Expr::This(_));
                let object = self.expr(file, *object);
                if name.starts_with('#') {
                    return match facts.privates.get(&id) {
                        Some(&class) => object.every(|o| self.private(o, (file, class), name, own)),
                        None => Ty::Unknown,
                    };
                }
                self.member(&object, name, own)
            }
            Expr::Call { callee, args } => {
                let callee = self.expr(file, *callee);
                callee.every(|c| self.call(c, file, args))
            }
            Expr::New { callee, type_args } => match self.expr(file, *callee) {
                class @ (Ty::Class(_) | Ty::ThisClass(_)) => self.constructed(&class),
                Ty::Global(name) => {
                    let args = type_args
                        .iter()
                        .map(|&t| self.declared(facts, file, t, true))
                        .collect();
                    library::js_type(&name, args)
                }
                _ => Ty::Unknown,
            },
            Expr::Index(object, position) => {
                let object = self.expr(file, *object);
                object.every(|o| self.at(o, *position))
            }
            Expr::Slice(object) => {
                let object = self.expr(file, *object);
                object.every(|o| match o {
                    Ty::Tuple(items) => Ty::list(Ty::any(items.iter().cloned())),
                    Ty::List(_) | Ty::Text | Ty::Plain => o.clone(),
                    _ => Ty::Unknown,
                })
            }
            Expr::Each(object) => {
                let object = self.expr(file, *object);
                self.each(&object)
            }
            Expr::Item(object, position) => {
                let object = self.expr(file, *object);
                object.every(|o| match o {
                    Ty::Tuple(items) => items.get(*position).cloned().unwrap_or(Ty::Unknown),
                    other => self.each(other),
                })
            }
            Expr::Await(value) => {
                let python = self.python(file);
                let value = self.expr(file, *value);
                value.every(|v| match v {
                    Ty::Promise(value) => (**value).clone(),
                    other if !python => other.clone(),
                    _ => Ty::Unknown,
                })
            }
            Expr::Enter(value, is_async) => {
                let value = self.expr(file, *value);
                value.every(|v| match v {
                    Ty::Context(value) => (**value).clone(),
                    Ty::Object(_) | Ty::This(_) => {
                        if !is_async {
                            let enter = self.member(v, "__enter__", false);
                            return self.call(&enter, file, &[]);
                        }
                        let enter = self.member(v, "__aenter__", false);
                        match self.call(&enter, file, &[]) {
                            Ty::Promise(value) => (*value).clone(),
                            _ => Ty::Unknown,
                        }
                    }
                    _ => Ty::Unknown,
                })
            }
            Expr::Instance(class) => {
                let class = self.expr(file, *class);
                self.instance(&class)
            }
            Expr::OneOf(ids) => self.all(file, ids),
            Expr::And(left, right) => {
                let falsy = self.expr(file, *left).every(|part| self.falsy(part));
                Ty::any([falsy, self.expr(file, *right)])
            }
            Expr::List(ids) => Ty::list(self.all(file, ids)),
            Expr::Tuple(ids) => Ty::tuple(ids.iter().map(|&i| self.expr(file, i)).collect()),
            Expr::Dict(pairs) => {
                let (keys, values): (Vec<Id>, Vec<Id>) = pairs.iter().copied().unzip();
                Ty::map(self.all(file, &keys), self.all(file, &values))
            }
            Expr::Function(f) => Ty::Function((file, *f), None),
            Expr::Typed(ty) => self.declared(facts, file, *ty, false),
            Expr::Argument {
                callee,
                first,
                arg,
                param,
            } => {
                let callee = self.expr(file, *callee);
                callee.every(|c| self.argument(c, file, *first, *arg, *param))
            }
            Expr::Declared { ty, param } => match self.declared(facts, file, *ty, false) {
                Ty::Callable(f) => f.0.get(*param).cloned().unwrap_or(Ty::Unknown),
                _ => Ty::Unknown,
            },
        }
    }

    /// What `new` gives for a JavaScript class: an instance, or the object
    /// that its constructor or one it runs returns in place of that.
    fn constructed(&mut self, class: &Ty) -> Ty {
        let instance = class.turned();
        let Some(place) = class.class() else {
            return instance;
        };
        let mut found = Vec::new();
        for (file, class) in self.lineage(place).iter().flatten().copied() {
            let Some(facts) = self.facts(file) else {
                return Ty::Unknown;
            };
            for m in members(&facts.classes[class], "constructor", false, false) {
                let Value::Function(f) = m.value else {
                    continue;
                };
                let f = &facts.functions[f];
                let mut replaced = f.always_returns;
                for &returned in &f.returns {
                    let returned = self.expr(file, returned);
                    for part in returned.parts() {
                        match part {
                            Ty::Unknown => return Ty::Unknown,
                            // What is not an object leaves the instance.
                            Ty::This(_) | Ty::Nothing | Ty::Text | Ty::Plain => replaced = false,
                            other => found.push(other.clone()),
                        }
                    }
                }
                if replaced {
                    return Ty::any(found);
                }
            }
        }
        found.push(instance);
        Ty::any(found)
    }

    /// What is left of a Python value where it is false: an object is so
    /// only by a method of its class, and the language's own values then
    /// hold nothing.
    fn falsy(&mut self, value: &Ty) -> Ty {
        let Some(class) = value.instance_of() else {
            return match value {
                Ty::Text | Ty::Plain | Ty::List(_) | Ty::Tuple(_) | Ty::Map(_) => Ty::Nothing,
                Ty::Class(_) | Ty::ThisClass(_) | Ty::Function(..) => Ty::Nothing,
                other => other.clone(),
            };
        };
        let lineage = self.lineage(class);
        let truthy = ["__bool__", "__len__"]
            .iter()
            .all(|name| matches!(self.look_up(&lineage, false, name), Found::Missing));
        if truthy {
            Ty::Nothing
        } else {
            value.clone()
        }
    }

    /// What `copy.copy` or `copy.deepcopy` gives for `value`, which a method
    /// `hook` of its class decides.
    fn copied(&mut self, value: &Ty, file: usize, hook: &str) -> Ty {
        let Some(class) = value.instance_of() else {
            return value.clone();
        };
        let lineage = self.lineage(class);
        match self.look_up(&lineage, false, hook) {
            Found::Member(_) => {
                let method = self.member(value, hook, false);
                self.call(&method, file, &[])
            }
            Found::Missing => value.clone(),
            Found::Unknown => Ty::Unknown,
        }
    }

    /// What a call of a Python class gives: an instance, or an object of
    /// another class that the `__call__` of its metaclass or its own `__new__`
    /// is known to return. Most return an instance in ways that are not
    /// evaluated, as from a cache.
    fn created(&mut self, callee: &Ty, class: Place) -> Ty {
        let lineage = self.lineage(class);
        // A class takes the metaclass of its bases.
        let metaclass = lineage.iter().flatten().find_map(|&(file, id)| {
            let written = self.facts(file)?.classes[id].metaclass?;
            Some((file, written))
        });
        let metaclass = metaclass.map(|(file, written)| self.expr(file, written));
        if let Some(Ty::Class(metaclass)) = metaclass {
            let lineage = self.lineage(metaclass);
            if let Some(made) = self.made_by(&lineage, false, "__call__", metaclass, class) {
                return made;
            }
        }
        self.made_by(&lineage, true, "__new__", class, class)
            .unwrap_or_else(|| callee.turned())
    }

    /// What the method `name` returns in place of an instance of `class`, if
    /// that is known to be of other classes.
    fn made_by(
        &mut self,
        methods: &[Option<Place>],
        is_static: bool,
        name: &str,
        receiver: Place,
        class: Place,
    ) -> Option<Ty> {
        let Found::Member((file, owner)) = self.look_up(methods, is_static, name) else {
            return None;
        };
        let facts = self.facts(file)?;
        let mut found = members(&facts.classes[owner], name, is_static, true);
        let (Some(method), None) = (found.next(), found.next()) else {
            return None;
        };
        let Value::Function(f) = method.value else {
            return None;
        };
        let receiver = Receiver {
            class: receiver,
            own: false,
        };
        let made = self.result((file, f), Some(receiver));
        let lineage = self.lineage(class);
        let other = made.parts().iter().all(|part| {
            part.instance_of().is_some_and(|c| {
                !self.lineage(c).contains(&Some(class)) && !lineage.contains(&Some(c))
            })
        });
        other.then_some(made)
    }

    /// The name that `id` spells, where it is written in quotes there or
    /// where the constant it names is declared.
    fn spelled(&self, file: usize, id: Id) -> Option<String> {
        let (mut file, mut id) = (file, id);
        for _ in 0..NESTED {
            let facts = self.facts(file)?;
            let (name, scope) = match &facts.exprs[id] {
                Expr::Word(word) => return Some(word.to_string()),
                Expr::Name { name, scope, .. } => (name, facts.declaring(name, *scope)?),
                _ => return None,
            };
            match facts.only(name, scope)? {
                Value::Init(value) => id = *value,
                Value::Import { module, member } => {
                    let (target, name) = self.js_import(file, module, member.as_deref())?;
                    let facts = self.facts(target)?;
                    let Value::Init(value) = facts.only(&name?, 0)? else {
                        return None;
                    };
                    (file, id) = (target, *value);
                }
                _ => return None,
            }
        }
        None
    }

    /// An instance of what a type test names.
    fn instance(&self, class: &Ty) -> Ty {
        match class {
            Ty::Class(_) | Ty::ThisClass(_) => class.turned(),
            Ty::Tuple(classes) => Ty::any(classes.iter().map(|c| self.instance(c))),
            Ty::Global(name) => match &**name {
                "str" => Ty::Text,
                "int" | "float" | "bool" | "bytes" => Ty::Plain,
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    /// What `name` holds where it is read: at `site`, or at any time for an
    /// annotation or an importing file.
    fn name(
        &mut self,
        facts: &Facts,
        file: usize,
        name: &str,
        scope: Id,
        site: Option<usize>,
    ) -> Ty {
        if let Some(id) = facts.declaring(name, scope) {
            let at = &facts.scopes[id];
            let bindings = at.values.get(name).map_or(&[][..], Vec::as_slice);
            let here = facts.scopes[scope].function == at.function;
            // A star import after the name is bound can bind it again.
            let last = bindings.last().map_or(0, |b| b.at);
            let before = match site.filter(|_| here) {
                Some(at) => facts.stars.partition_point(|&s| s < at),
                None => facts.stars.len(),
            };
            if id == 0 && before > 0 && facts.stars[before - 1] > last {
                let modules = self.calls.modules;
                let (path, member) = match modules.python_value(modules.path(file), name) {
                    Some(found) => found,
                    None => return Ty::Unknown,
                };
                if let Some(target) = modules.index(path).filter(|&t| t != file) {
                    return self.top(target, member);
                }
            }
            if bindings.len() > WRITES {
                return Ty::Unknown;
            }
            return self.bound(facts, file, (name, bindings, at), site, here);
        }
        if self.python(file) {
            // A star import can bind it.
            let modules = self.calls.modules;
            if let Some((path, member)) = modules.python_value(modules.path(file), name) {
                if let Some(target) = modules.index(path).filter(|&t| t != file) {
                    return self.top(target, member);
                }
            }
        }
        Ty::Global(name.into())
    }

    fn bound(
        &mut self,
        facts: &Facts,
        file: usize,
        (name, bindings, scope): (&str, &[Binding], &Scope),
        site: Option<usize>,
        here: bool,
    ) -> Ty {
        // A type test around the use, with no write in between.
        if let Some(site) = site {
            // A use in a function made there runs after later writes, and
            // one in a loop after those the loop repeats.
            let replaced = |test: &Binding| {
                bindings.iter().any(|b| {
                    !b.narrows
                        && test.block.contains(&b.at)
                        && test.at <= b.at
                        && (!here || b.at < site || repeats(facts, site, b.at, test.at))
                })
            };
            let test = bindings
                .iter()
                .filter(|b| b.narrows && b.block.contains(&site))
                .max_by_key(|b| b.at);
            if let Some(test) = test {
                if !replaced(test) {
                    return self.value(facts, file, &test.value);
                }
            }
        }
        let typed = bindings
            .iter()
            .find(|b| !b.narrows && matches!(b.value, Value::Typed(_)));
        if let Some(typed) = typed {
            // A later value of its own type is what a Python name holds.
            let held = if self.python(file) {
                self.written(facts, file, (name, bindings, scope), site, here)
            } else {
                Ty::Unknown
            };
            return match held {
                Ty::Unknown => self.value(facts, file, &typed.value),
                held => held,
            };
        }
        self.written(facts, file, (name, bindings, scope), site, here)
    }

    /// What the writes of a name that can be the last before `site` give it.
    fn written(
        &mut self,
        facts: &Facts,
        file: usize,
        (name, bindings, scope): (&str, &[Binding], &Scope),
        site: Option<usize>,
        here: bool,
    ) -> Ty {
        let writes = || bindings.iter().filter(|b| !b.narrows);
        let python = self.python(file);
        let mut found = Vec::new();
        match site.filter(|_| here) {
            // Each write that can be the last one before the use.
            Some(site) => {
                let last = writes()
                    .filter(|b| !b.remote && b.at <= site && b.block.contains(&site))
                    .max_by_key(|b| b.at);
                let from = last.map_or(0, |b| b.at);
                for b in writes() {
                    let is_last = last.is_some_and(|l| std::ptr::eq(l, b));
                    // A later write in a loop around the use, unless the
                    // loop writes the name again before the use.
                    if is_last
                        || b.remote
                        || b.at > from && b.at <= site
                        || b.at > site && repeats(facts, site, b.at, from)
                    {
                        found.push(&b.value);
                    }
                }
            }
            None => {
                // A Python function runs after its module is set up, so the
                // last write there that always runs replaces the earlier.
                let local = || writes().filter(|b| !b.remote);
                let start = local().map(|b| b.block.start).min().unwrap_or(0);
                let end = local().map(|b| b.block.end).max().unwrap_or(0);
                // A function in another can run before that one ends.
                let module = scope.parent.is_none();
                let always = local()
                    .filter(|b| python && module && b.block.start == start && b.block.end == end)
                    .max_by_key(|b| b.at);
                let from = always.map_or(0, |b| b.at);
                let kept = || writes().filter(|b| b.remote || b.at >= from);
                // One taken back under a condition is not certain.
                if always.is_some_and(|a| {
                    kept().any(|b| {
                        !b.remote && b.at > a.at && matches!(&b.value, Value::Init(e) if matches!(facts.exprs[*e], Expr::Nothing))
                    })
                }) {
                    return Ty::Unknown;
                }
                found.extend(kept().map(|b| &b.value));
            }
        }
        // A script that imports itself reads what it declares.
        if found.len() > 1 {
            found.retain(|v| match v {
                Value::Import { module, member } => {
                    member.as_deref() != Some(name) || !self.names_itself(file, module)
                }
                _ => true,
            });
        }
        if found.is_empty() {
            return Ty::Unknown;
        }
        let grown = scope.grown.get(name);
        let mut types = Vec::new();
        for value in found {
            // An import marked `type` on its way carries no value.
            if matches!(value, Value::Import { .. })
                && self.typescript(file)
                && self
                    .calls
                    .aliases()
                    .type_only(self.calls.modules.path(file), name)
            {
                return Ty::Unknown;
            }
            let mut ty = self.value(facts, file, value);
            let settled = match value {
                Value::Init(e) => grown.is_none() || self.settled(facts, file, *e),
                Value::Typed(_) => true,
                _ => grown.is_none(),
            };
            if let Some(added) = grown.filter(|_| !settled) {
                ty = self.with_added(&ty, file, added);
            }
            if ty == Ty::Unknown {
                return ty;
            }
            types.push(ty);
        }
        Ty::any(types)
    }

    /// `ty` once code has added elements to it, each of which can then be
    /// read from it. Nothing is known of what an empty one holds.
    fn with_added(&mut self, ty: &Ty, file: usize, added: &Added) -> Ty {
        let Some(values) = &added.0 else {
            return ty.grown();
        };
        // What is added can be read from the same collection.
        if std::mem::replace(&mut self.adding, true) {
            self.partial = true;
            return ty.grown();
        }
        let values: Vec<Ty> = values.iter().map(|&v| self.expr(file, v)).collect();
        self.adding = false;
        let with = |held: &Ty| match held {
            Ty::Nothing => Ty::Unknown,
            held => Ty::any(std::iter::once(held).chain(&values).cloned()),
        };
        ty.every(|t| match t {
            Ty::List(item) => Ty::list(with(item)),
            Ty::Set(item) => Ty::set(with(item)),
            Ty::Record(value) => Ty::record(with(value)),
            Ty::Map(entry) => Ty::map(Ty::Unknown, with(&entry.1)),
            other => other.grown(),
        })
    }

    /// Whether the type of what a collection holds is declared, rather than
    /// inferred from what it holds at first.
    fn settled(&mut self, facts: &Facts, file: usize, id: Id) -> bool {
        if !self.enter() {
            return false;
        }
        let settled = match &facts.exprs[id] {
            Expr::Typed(_) | Expr::Nothing => true,
            Expr::New { type_args, .. } => !type_args.is_empty(),
            Expr::Index(object, _)
            | Expr::Slice(object)
            | Expr::Each(object)
            | Expr::Item(object, _) => self.settled(facts, file, *object),
            Expr::OneOf(ids) => ids.iter().all(|&e| self.settled(facts, file, e)),
            Expr::And(left, right) => {
                self.settled(facts, file, *left) && self.settled(facts, file, *right)
            }
            Expr::Name { name, scope, .. } => {
                let found = facts.declaring(name, *scope);
                let found = found.and_then(|s| facts.scopes[s].values.get(name));
                found.is_some_and(|bindings| {
                    let mut writes = bindings.iter().filter(|b| !b.narrows).take(WRITES);
                    writes.clone().any(|b| matches!(b.value, Value::Typed(_)))
                        || writes.all(|b| match b.value {
                            Value::Init(e) => self.settled(facts, file, e),
                            _ => false,
                        })
                })
            }
            Expr::Call { callee, .. } => match self.expr(file, *callee) {
                Ty::Function((file, f), _) => self
                    .facts(file)
                    .is_some_and(|facts| facts.functions[f].result.is_some()),
                // What a method of a collection returns holds the same.
                Ty::Method(_) => match &facts.exprs[*callee] {
                    Expr::Member(object, _) => self.settled(facts, file, *object),
                    _ => false,
                },
                _ => false,
            },
            Expr::Member(object, name) => match self.expr(file, *object) {
                Ty::Object((file, class)) | Ty::This((file, class)) => {
                    self.facts(file).is_some_and(|facts| {
                        let found = members(&facts.classes[class], name, false, true);
                        found
                            .into_iter()
                            .any(|m| matches!(m.value, Value::Typed(_)))
                    })
                }
                _ => false,
            },
            _ => false,
        };
        self.depth -= 1;
        settled
    }

    /// What the name of a class holds: the class, or another one that a
    /// decorator is known to return. Most return the class in ways that are
    /// not evaluated, such as their own parameter.
    fn decorated(&mut self, facts: &Facts, file: usize, class: Id) -> Ty {
        let mut held = Ty::Class((file, class));
        for &decorator in facts.classes[class].decorators.iter().rev() {
            let decorator = self.expr(file, decorator);
            let made = self.call(&decorator, file, &[]);
            if matches!(decorator, Ty::Function(..)) && matches!(made, Ty::Class(_)) {
                held = made;
            }
        }
        held
    }

    fn value(&mut self, facts: &Facts, file: usize, value: &Value) -> Ty {
        match value {
            Value::Function(f) => Ty::Function((file, *f), None),
            Value::Class(c) => self.decorated(facts, file, *c),
            Value::Typed(ty) => self.declared(facts, file, *ty, false),
            Value::Init(e) => self.expr(file, *e),
            Value::Opaque => Ty::Unknown,
            Value::Import { module, member } => self.import(file, module, member.as_deref()),
        }
    }

    fn import(&mut self, file: usize, module: &str, member: Option<&str>) -> Ty {
        if !self.enter() {
            return Ty::Unknown;
        }
        let ty = if self.python(file) {
            self.python_import(file, module, member)
        } else {
            match self.js_import(file, module, member) {
                Some((target, None)) => Ty::Module(target),
                Some((target, Some(name))) => self.top(target, &name),
                None => Ty::Unknown,
            }
        };
        self.depth -= 1;
        ty
    }

    /// The file, and the name in it, that a JavaScript import leads to
    /// through re-exports.
    fn js_import(
        &self,
        file: usize,
        module: &str,
        member: Option<&str>,
    ) -> Option<(usize, Option<String>)> {
        let modules = self.calls.modules;
        let (target, ..) = modules.resolve(modules.path(file), module)?;
        match member {
            None => Some((target, None)),
            Some(member) => {
                let (file, name) = self.js_export(target, member)?;
                Some((file, name))
            }
        }
    }

    fn js_export(&self, target: usize, member: &str) -> Option<(usize, Option<String>)> {
        let modules = self.calls.modules;
        let reached = js_calls::Imported::of_export(modules, target, member);
        // A star export reaches files that need not declare the name, and an
        // import there is exported only by a list that names it.
        let declares = |path: &str, name: &str, renamed: bool, imports: bool| {
            let facts = modules.index(path).and_then(|i| self.facts(i));
            facts.is_some_and(|f| {
                let top = &f.scopes[0];
                let exported = f.exports.as_ref().is_none_or(|e| e.contains(name));
                (renamed || exported)
                    && (top.types.contains_key(name)
                        || top.values.get(name).is_some_and(|b| {
                            imports || !b.iter().any(|b| matches!(b.value, Value::Import { .. }))
                        }))
            })
        };
        let only = |imports: bool| {
            let mut found = reached.iter().filter(|(path, name, renamed)| {
                name == "*" || name == "default" || declares(path, name, *renamed, imports)
            });
            match (found.next(), found.next()) {
                (Some(found), None) => Some(found.clone()),
                _ => None,
            }
        };
        let (path, name, _) = only(false).or_else(|| only(true))?;
        let file = modules.index(path)?;
        if name == "*" {
            return Some((file, None));
        }
        let name = if name == "default" {
            modules.default_binding(path)?.to_owned()
        } else {
            name
        };
        Some((file, Some(name)))
    }

    fn python_import(&mut self, file: usize, module: &str, member: Option<&str>) -> Ty {
        let modules = self.calls.modules;
        let path = modules.path(file);
        let Some(member) = member else {
            return match modules.resolve(path, module) {
                Some((target, ..)) => Ty::Module(target),
                None if modules.python_absolute_exists(module) => Ty::Unknown,
                None => Ty::Library(module.into()),
            };
        };
        let Some((start, ..)) = modules.resolve(path, module) else {
            // A package without an initializer still holds modules.
            if let Some(target) = self.submodule(path, module, member) {
                return Ty::Module(target);
            }
            return if module.starts_with('.') || modules.python_absolute_exists(module) {
                Ty::Unknown
            } else {
                library::python_member(module, member)
            };
        };
        let ty = self.top(start, member);
        if ty == Ty::Unknown {
            let defined = self
                .facts(start)
                .is_some_and(|f| f.scopes[0].values.contains_key(member));
            if !defined {
                if let Some(target) = self.submodule(path, module, member) {
                    return Ty::Module(target);
                }
            }
        }
        ty
    }

    /// Whether a Python module path is the importing file's own.
    fn names_itself(&self, file: usize, module: &str) -> bool {
        let path = self.calls.modules.path(file);
        let own = path.strip_suffix(".py").unwrap_or(path);
        let named = module.replace('.', "/");
        !named.starts_with('/')
            && own
                .strip_suffix(named.as_str())
                .is_some_and(|dir| dir.is_empty() || dir.ends_with('/'))
    }

    fn submodule(&self, path: &str, module: &str, member: &str) -> Option<usize> {
        let dot = if module.ends_with('.') { "" } else { "." };
        let spec = format!("{module}{dot}{member}");
        self.calls.modules.resolve(path, &spec).map(|r| r.0)
    }

    /// A module-level name of `file`, as an importing file sees it.
    fn top(&mut self, file: usize, name: &str) -> Ty {
        let Some(facts) = self.facts(file) else {
            return Ty::Unknown;
        };
        match self.name(&facts, file, name, 0, None) {
            // The language's own names are not exported.
            Ty::Global(_) if !facts.scopes[0].values.contains_key(name) => Ty::Unknown,
            ty => ty,
        }
    }

    /// The instance type a declaration's annotation names. Seen from
    /// `outside` the declaration, its type parameters stand for whatever
    /// the use gives them.
    fn declared(&mut self, facts: &Facts, file: usize, ty: Id, outside: bool) -> Ty {
        if !self.enter() {
            return Ty::Unknown;
        }
        let found = self.annotated(facts, file, ty, outside);
        self.depth -= 1;
        found
    }

    fn annotated(&mut self, facts: &Facts, file: usize, ty: Id, outside: bool) -> Ty {
        match &facts.types[ty] {
            Type::Unknown | Type::This => Ty::Unknown,
            Type::Nothing => Ty::Nothing,
            Type::Text => Ty::Text,
            Type::Plain => Ty::Plain,
            Type::List(item) => Ty::list(self.declared(facts, file, *item, outside)),
            Type::Tuple(items) => Ty::tuple(self.each_declared(facts, file, items, outside)),
            Type::Union(items) => Ty::any(self.each_declared(facts, file, items, outside)),
            Type::Function { params, result } => {
                let params = self.each_declared(facts, file, params, outside);
                let result = self.declared(facts, file, *result, outside);
                Ty::callable(params, result)
            }
            Type::Object(class) => Ty::Object((file, *class)),
            Type::Value(value) => self.expr(file, *value),
            Type::Named { path, args, scope } => {
                let args = self.each_declared(facts, file, args, outside);
                if self.python(file) {
                    self.python_type(facts, file, path, *scope, args)
                } else {
                    self.js_type(facts, file, path, *scope, args, outside)
                }
            }
        }
    }

    fn each_declared(&mut self, facts: &Facts, file: usize, ids: &[Id], outside: bool) -> Vec<Ty> {
        ids.iter()
            .map(|&t| self.declared(facts, file, t, outside))
            .collect()
    }

    fn python_type(
        &mut self,
        facts: &Facts,
        file: usize,
        path: &str,
        scope: Id,
        args: Vec<Ty>,
    ) -> Ty {
        let mut parts = path.split('.');
        let first = parts.next().unwrap_or(path);
        let mut ty = self.name(facts, file, first, scope, None);
        for part in parts {
            ty = self.member(&ty, part, false);
        }
        match ty {
            Ty::Class(_) | Ty::ThisClass(_) => ty.turned(),
            Ty::Global(name) => library::python_type(&name, args),
            _ => Ty::Unknown,
        }
    }

    fn js_type(
        &mut self,
        facts: &Facts,
        file: usize,
        path: &str,
        scope: Id,
        args: Vec<Ty>,
        outside: bool,
    ) -> Ty {
        let (first, rest) = match path.split_once('.') {
            Some((first, rest)) => (first, Some(rest)),
            None => (path, None),
        };
        let mut next = Some(scope);
        while let Some(id) = next {
            let at = &facts.scopes[id];
            next = at.parent;
            if let Some(declared) = at.types.get(first) {
                let ([declared], None) = (declared.as_slice(), rest) else {
                    return Ty::Unknown;
                };
                return match declared {
                    TypeDeclaration::Class(class) => Ty::Object((file, *class)),
                    // Its own parameters are not known to its users.
                    TypeDeclaration::Alias(ty) => self.declared(facts, file, *ty, true),
                    TypeDeclaration::Parameter(Some(bound)) if !outside => {
                        self.declared(facts, file, *bound, false)
                    }
                    TypeDeclaration::Parameter(_) => Ty::Unknown,
                };
            }
            let Some(bindings) = at.values.get(first) else {
                continue;
            };
            let [binding] = bindings.as_slice() else {
                return Ty::Unknown;
            };
            let Value::Import { module, member } = &binding.value else {
                return Ty::Unknown;
            };
            return match (self.js_import(file, module, member.as_deref()), rest) {
                (Some((target, Some(name))), None) => self.top_type(target, &name),
                (Some((target, None)), Some(name)) => match self.js_export(target, name) {
                    Some((target, Some(name))) => self.top_type(target, &name),
                    _ => Ty::Unknown,
                },
                _ => Ty::Unknown,
            };
        }
        if rest.is_some() {
            return Ty::Unknown;
        }
        library::js_type(first, args)
    }

    fn top_type(&mut self, file: usize, name: &str) -> Ty {
        if !self.enter() {
            return Ty::Unknown;
        }
        let ty = match self.facts(file) {
            Some(facts)
                if facts.scopes[0].types.contains_key(name)
                    || facts.scopes[0].values.contains_key(name) =>
            {
                self.js_type(&facts, file, name, 0, Vec::new(), true)
            }
            _ => Ty::Unknown,
        };
        self.depth -= 1;
        ty
    }

    fn member(&mut self, object: &Ty, name: &str, own: bool) -> Ty {
        if let Ty::Or(parts) = object {
            // A primitive that has no such method is not what is called.
            return Ty::any(parts.iter().map(|p| match p {
                Ty::Text | Ty::Plain if !library::has(name) => Ty::Nothing,
                p => self.member(p, name, own),
            }));
        }
        match object {
            // `self.__class__` and `this.constructor`.
            Ty::Object(class) | Ty::This(class) if self.names_class(*class, name) => {
                object.turned()
            }
            Ty::Object(class) => self.found(*class, false, false, name, own),
            Ty::This(class) => self.found(*class, true, false, name, own),
            Ty::Class(class) => self.found(*class, false, true, name, own),
            Ty::ThisClass(class) => self.found(*class, true, true, name, own),
            Ty::Module(file) => {
                if self.python(*file) {
                    let ty = self.top(*file, name);
                    if ty != Ty::Unknown {
                        return ty;
                    }
                    // A package also gives the modules in it.
                    let path = self.calls.modules.path(*file);
                    return if path.rsplit('/').next() == Some("__init__.py") {
                        self.python_import(*file, ".", Some(name))
                    } else {
                        ty
                    };
                }
                match self.js_export(*file, name) {
                    Some((file, Some(name))) => self.top(file, &name),
                    Some((file, None)) => Ty::Module(file),
                    None => Ty::Unknown,
                }
            }
            Ty::Library(module) => library::python_member(module, name),
            Ty::Record(value) => (**value).clone(),
            Ty::Text
            | Ty::List(_)
            | Ty::Set(_)
            | Ty::Map(_)
            | Ty::Promise(_)
            | Ty::Tuple(_)
            | Ty::Global(_) => Ty::method(object.clone(), name),
            _ => Ty::Unknown,
        }
    }

    fn bodyless(&self, (file, function): Place) -> bool {
        self.facts(file)
            .is_none_or(|f| f.functions[function].bodyless)
    }

    /// Whether `name` gives the class of an instance of `class`.
    fn names_class(&self, (file, class): Place, name: &str) -> bool {
        match name {
            "__class__" => self.python(file),
            "constructor" => {
                !self.python(file)
                    && self
                        .facts(file)
                        .is_some_and(|f| f.classes[class].kind == ClassKind::Class)
            }
            _ => false,
        }
    }

    /// Member `name` of `class`, read from an instance or from the class
    /// itself, and through `this` or not.
    fn found(&mut self, class: Place, this: bool, is_static: bool, name: &str, own: bool) -> Ty {
        let receiver = Receiver { class, own: this };
        let lineage = self.lineage(class);
        let found = self.look_up(&lineage, is_static, name);
        self.read(found, receiver, is_static, name, own)
    }

    /// Member `name` of `super()` in `class`.
    fn inherited(&mut self, class: Place, is_static: bool, name: &str) -> Ty {
        let lineage = self.lineage(class);
        let above = lineage.get(1..).unwrap_or_default();
        let found = self.look_up_in(above, is_static, name, true);
        let receiver = Receiver { class, own: true };
        self.read(found, receiver, is_static, name, true)
    }

    /// Private member `name` of `class`, which its instances and those of
    /// its subclasses have, whatever else a subclass declares.
    fn private(&mut self, object: &Ty, class: Place, name: &str, own: bool) -> Ty {
        let (receiver, is_static) = match object {
            Ty::Object(at) | Ty::This(at) if self.lineage(*at).contains(&Some(class)) => {
                (*at, false)
            }
            Ty::Class(at) | Ty::ThisClass(at) if *at == class => (*at, true),
            _ => return Ty::Unknown,
        };
        let receiver = Receiver {
            class: receiver,
            own: object.has_this(),
        };
        let found = self.look_up(&[Some(class)], is_static, name);
        self.read(found, receiver, is_static, name, own)
    }

    /// Whether the class of `object` or a base declares a member under a
    /// computed name that is `name` before it declares `name` itself.
    fn replaces(&mut self, object: &Ty, name: &str) -> bool {
        let (class, is_static) = match object {
            Ty::Object(class) | Ty::This(class) => (*class, false),
            Ty::Class(class) | Ty::ThisClass(class) => (*class, true),
            _ => return false,
        };
        for class in self.lineage(class).iter().flatten() {
            let Some(facts) = self.facts(class.0) else {
                return false;
            };
            let any = self.python(class.0);
            let found: Vec<_> = members(&facts.classes[class.1], name, is_static, any).collect();
            if self.renamed(*class, name, is_static, &found, true) {
                return true;
            }
            if !found.is_empty() {
                return false;
            }
        }
        false
    }

    /// Whether `class` may declare `name` under a name it computes, which
    /// then replaces `found`, or what its bases declare when that is empty.
    /// With `known`, only a computed name that is known to be `name` counts.
    fn renamed(
        &mut self,
        class: Place,
        name: &str,
        is_static: bool,
        found: &[&Member],
        known: bool,
    ) -> bool {
        // No computed name is private or that of the constructor.
        if name.starts_with('#') || name == "constructor" {
            return false;
        }
        let Some(facts) = self.facts(class.0) else {
            return true;
        };
        let any = self.python(class.0);
        for (i, m) in facts.classes[class.1].computed.iter().enumerate() {
            let replaces = found.iter().all(|f| match (m.origin, f.origin) {
                _ if m.key.is_none() => false,
                (Origin::Field, Origin::Body) => true,
                (Origin::Body, Origin::Body) | (Origin::Field, _) => f.place <= i,
                _ => false,
            });
            // A number or a text is no method.
            let value = m.value.map(|value| self.expr(class.0, value));
            if matches!(value, Some(Ty::Plain | Ty::Text)) {
                continue;
            }
            // Neither a symbol nor a number is a name that code writes out.
            if (any || m.is_static == is_static)
                && replaces
                && m.key
                    .map_or(!known, |key| match self.spelled(class.0, key) {
                        Some(spelled) => spelled == name,
                        // A text that is put together or written again can
                        // be any name.
                        None if known => self.expr(class.0, key) == Ty::Text,
                        None => self.expr(class.0, key) != Ty::Plain,
                    })
            {
                return true;
            }
        }
        false
    }

    fn look_up(&mut self, lineage: &[Option<Place>], is_static: bool, name: &str) -> Found {
        self.look_up_in(lineage, is_static, name, false)
    }

    /// As `look_up`. A JavaScript `super.name`, unlike other reads, finds
    /// what the class bodies declare and never a field of the instance.
    fn look_up_in(
        &mut self,
        lineage: &[Option<Place>],
        is_static: bool,
        name: &str,
        on_super: bool,
    ) -> Found {
        for (i, class) in lineage.iter().enumerate() {
            let Some(place) = *class else {
                return Found::Unknown;
            };
            let Some(facts) = self.facts(place.0) else {
                return Found::Unknown;
            };
            let any = self.python(place.0);
            let skips = on_super && !any && !is_static;
            let found: Vec<_> = members(&facts.classes[place.1], name, is_static, any)
                .filter(|m| !skips || m.origin != Origin::Field)
                .collect();
            if self.renamed(place, name, is_static, &found, false) {
                return Found::Unknown;
            }
            if !found.is_empty() {
                // A base's field is the instance's own, so it hides what a
                // subclass declares in its body.
                let body = found.iter().all(|m| m.origin == Origin::Body);
                let hidden = !any && !is_static && !skips && body && name != "constructor" && {
                    lineage[i + 1..].iter().flatten().any(|base| {
                        self.facts(base.0).is_some_and(|facts| {
                            let class = &facts.classes[base.1];
                            members(class, name, false, false).any(|m| m.origin == Origin::Field)
                                || class.computed.iter().any(|m| {
                                    m.origin == Origin::Field
                                        && !m.is_static
                                        && m.key.is_none_or(|k| match self.spelled(base.0, k) {
                                            Some(spelled) => spelled == name,
                                            None => self.expr(base.0, k) != Ty::Plain,
                                        })
                                })
                        })
                    })
                };
                return if hidden {
                    Found::Unknown
                } else {
                    Found::Member(place)
                };
            }
        }
        Found::Missing
    }

    fn read(
        &mut self,
        found: Found,
        receiver: Receiver,
        is_static: bool,
        name: &str,
        own: bool,
    ) -> Ty {
        let Found::Member((file, class)) = found else {
            return Ty::Unknown;
        };
        let Some(facts) = self.facts(file) else {
            return Ty::Unknown;
        };
        let any = self.python(file);
        let place = (file, class);
        let class = &facts.classes[class];
        let members: Vec<&Member> = members(class, name, is_static, any).collect();
        if members.iter().all(|m| m.origin == Origin::Initializer)
            && self.replaced(place, receiver.class)
        {
            return Ty::Unknown;
        }
        let functions: Vec<Id> = members
            .iter()
            .filter_map(|m| match m.value {
                Value::Function(f) => Some(f),
                _ => None,
            })
            .collect();
        match functions.as_slice() {
            [] => {}
            // What else is assigned to the name replaces the method, but
            // goes to the setter of a class's accessor.
            [f] if members.len() > 1
                && (class.kind == ClassKind::Object || !facts.functions[*f].property) =>
            {
                return Ty::Unknown
            }
            [f] => {
                // A method can be replaced like any other member; a value
                // for a property goes to its setter.
                if !facts.functions[*f].property
                    && self.rewritten(&facts, file, name, Some(receiver))
                {
                    return Ty::Unknown;
                }
                // `Base.copy(x)` runs the method on its argument.
                let on_argument = any && is_static && !facts.functions[*f].on_class;
                let held = Some(receiver).filter(|_| !on_argument);
                let function = Ty::Function((file, *f), held);
                return if facts.functions[*f].property {
                    self.call(&function, file, &[])
                } else {
                    function
                };
            }
            _ => return Ty::Unknown,
        }
        for m in &members {
            if let Value::Typed(ty) = m.value {
                return self.declared(&facts, file, ty, !own);
            }
        }
        // What only a method other than `__init__` assigns may be missing.
        let assigned = members.iter().any(|m| m.origin != Origin::Method);
        if !assigned || self.rewritten(&facts, file, name, Some(receiver)) {
            return Ty::Unknown;
        }
        let grown = facts.grown.get(name);
        let mut types = Vec::new();
        for m in members {
            let mut ty = self.value(&facts, file, &m.value);
            if let Some(added) = grown {
                if !matches!(m.value, Value::Init(e) if self.settled(&facts, file, e)) {
                    ty = self.with_added(&ty, file, added);
                }
            }
            if ty == Ty::Unknown {
                return ty;
            }
            types.push(ty);
        }
        match Ty::any(types) {
            Ty::Function(place, _) => Ty::Function(place, Some(receiver)),
            ty => self.seen(&ty, Some(receiver)),
        }
    }

    /// `ty`, found in a method or a member of a class, as a use of it on
    /// `receiver` sees it: what `this` is there is that receiver.
    fn seen(&mut self, ty: &Ty, receiver: Option<Receiver>) -> Ty {
        if !ty.has_this() {
            return ty.clone();
        }
        match ty {
            Ty::This(class) => self
                .on(*class, receiver)
                .map_or(Ty::Unknown, |r| match r.own {
                    true => Ty::This(r.class),
                    false => Ty::Object(r.class),
                }),
            Ty::ThisClass(class) => {
                self.on(*class, receiver)
                    .map_or(Ty::Unknown, |r| match r.own {
                        true => Ty::ThisClass(r.class),
                        false => Ty::Class(r.class),
                    })
            }
            Ty::Function(at, Some(held)) => match self.on(held.class, receiver) {
                Some(r) => Ty::Function(*at, Some(r)),
                None => Ty::Unknown,
            },
            Ty::List(t) => Ty::list(self.seen(t, receiver)),
            Ty::Set(t) => Ty::set(self.seen(t, receiver)),
            Ty::Record(t) => Ty::record(self.seen(t, receiver)),
            Ty::Promise(t) => Ty::promise(self.seen(t, receiver)),
            Ty::Context(t) => Ty::context(self.seen(t, receiver)),
            Ty::Tuple(items) => Ty::tuple(self.each_seen(items, receiver)),
            Ty::Or(items) => Ty::any(self.each_seen(items, receiver)),
            Ty::Map(entry) => {
                let key = self.seen(&entry.0, receiver);
                Ty::map(key, self.seen(&entry.1, receiver))
            }
            Ty::Callable(f) => {
                let params = self.each_seen(&f.0, receiver);
                Ty::callable(params, self.seen(&f.1, receiver))
            }
            Ty::Method(m) => Ty::method(self.seen(&m.0, receiver), &m.1),
            other => other.clone(),
        }
    }

    fn each_seen(&mut self, items: &[Ty], receiver: Option<Receiver>) -> Vec<Ty> {
        items.iter().map(|t| self.seen(t, receiver)).collect()
    }

    // The receiver that `this` in `class` is, when it is one of the class.
    fn on(&mut self, class: Place, receiver: Option<Receiver>) -> Option<Receiver> {
        receiver.filter(|r| self.lineage(r.class).contains(&Some(class)))
    }

    /// Whether code of `file` may write member `name` of a `receiver` from
    /// outside its class.
    fn rewritten(
        &mut self,
        facts: &Facts,
        file: usize,
        name: &str,
        receiver: Option<Receiver>,
    ) -> bool {
        let receiver = receiver.map(|r| r.class);
        let objects = facts.written.get(name).into_iter().flatten();
        objects.into_iter().any(|object| {
            let Some((object, receiver)) = object.zip(receiver) else {
                return true;
            };
            match self.expr(file, object) {
                Ty::Object(class) | Ty::This(class) | Ty::Class(class) | Ty::ThisClass(class) => {
                    let bases = self.lineage(class);
                    bases.contains(&Some(receiver))
                        || bases.contains(&None)
                        || self.lineage(receiver).contains(&Some(class))
                }
                Ty::Module(_) => false,
                _ => true,
            }
        })
    }

    /// Whether a class between `receiver` and its base `class` has an
    /// `__init__` that does not run the one of the base.
    fn replaced(&mut self, class: Place, receiver: Place) -> bool {
        let lineage = self.lineage(receiver);
        let nearer = lineage.iter().flatten().take_while(|c| **c != class);
        nearer.into_iter().any(|&(file, class)| {
            self.facts(file).is_some_and(|facts| {
                members(&facts.classes[class], "__init__", false, true).any(|m| match m.value {
                    Value::Function(f) => !facts.functions[f].initializes,
                    _ => true,
                })
            })
        })
    }

    fn lineage(&mut self, class: Place) -> Lineage {
        if let Some(found) = self.calls.values.borrow().lineages.get(&class) {
            return found.clone();
        }
        // Also answers a class that is its own base.
        let unknown: Lineage = Rc::new(vec![Some(class), None]);
        self.calls
            .values
            .borrow_mut()
            .lineages
            .insert(class, unknown.clone());
        if !self.enter() {
            self.calls.values.borrow_mut().lineages.remove(&class);
            return unknown;
        }
        let outer = std::mem::take(&mut self.partial);
        let found = self.linearize(class).map_or(unknown, Rc::new);
        self.depth -= 1;
        let mut values = self.calls.values.borrow_mut();
        if self.partial {
            values.lineages.remove(&class);
        } else {
            values.lineages.insert(class, found.clone());
        }
        self.partial |= outer;
        found
    }

    fn linearize(&mut self, class: Place) -> Option<Vec<Option<Place>>> {
        let (file, id) = class;
        let facts = self.facts(file)?;
        let python = self.python(file);
        if facts.classes[id].bases.len() > BASES {
            return None;
        }
        let mut bases: Vec<Option<Place>> = Vec::new();
        for base in &facts.classes[id].bases {
            let ty = match base {
                Base::Value(e) => self.base(&facts, file, *e, python),
                Base::Type(t) => match self.declared(&facts, file, *t, true) {
                    ty @ (Ty::Object(_) | Ty::This(_)) => ty.turned(),
                    _ => Ty::Unknown,
                },
            };
            match ty {
                Ty::Class(class) | Ty::ThisClass(class) => bases.push(Some(class)),
                Ty::Nothing => {}
                _ => bases.push(None),
            }
        }
        // C3, which a single base makes a plain chain.
        let mut chains: Vec<Vec<Option<Place>>> = Vec::new();
        for base in &bases {
            chains.push(match base {
                Some(base) => self.lineage(*base).to_vec(),
                None => vec![None],
            });
        }
        chains.push(bases);
        let mut order = vec![Some(class)];
        loop {
            chains.retain(|c| !c.is_empty());
            if chains.is_empty() {
                return Some(order);
            }
            if order.len() == LINEAGE {
                order.push(None);
                return Some(order);
            }
            let next = chains
                .iter()
                .map(|c| c[0])
                .find(|head| !chains.iter().any(|c| c[1..].contains(head)));
            // Past a class outside the repository nothing is looked up.
            let Some(Some(next)) = next else {
                order.push(None);
                return Some(order);
            };
            order.push(Some(next));
            for c in &mut chains {
                if c[0] == Some(next) {
                    c.remove(0);
                }
            }
        }
    }

    /// A base class. Nothing for one that adds no members of its own.
    fn base(&mut self, facts: &Facts, file: usize, base: Id, python: bool) -> Ty {
        // `Generic[T]` and `Base[int]` are the classes they subscribe.
        let id = match facts.exprs[base] {
            Expr::Index(object, _) if python => object,
            _ => base,
        };
        match self.expr(file, id) {
            Ty::Global(name) if python && library::plain_base(&name) => Ty::Nothing,
            ty => ty,
        }
    }

    fn at(&mut self, object: &Ty, position: Option<usize>) -> Ty {
        match object {
            Ty::List(item) => (**item).clone(),
            Ty::Tuple(items) => match position {
                Some(i) => items.get(i).cloned().unwrap_or(Ty::Unknown),
                None => Ty::any(items.iter().cloned()),
            },
            Ty::Map(entry) => entry.1.clone(),
            Ty::Record(value) => (**value).clone(),
            Ty::Text => Ty::Text,
            // `Box[int]` is still the class.
            Ty::Class(class) | Ty::ThisClass(class) if self.python(class.0) => object.clone(),
            Ty::Object(class) | Ty::This(class) if self.python(class.0) => {
                let get = self.member(object, "__getitem__", false);
                self.call(&get, class.0, &[])
            }
            _ => Ty::Unknown,
        }
    }

    fn each(&mut self, object: &Ty) -> Ty {
        let python = self.calls.source.language == "Python";
        object.every(|o| match o {
            Ty::List(item) | Ty::Set(item) => (**item).clone(),
            Ty::Tuple(items) => Ty::any(items.iter().cloned()),
            Ty::Map(entry) if python => entry.0.clone(),
            Ty::Map(entry) => Ty::tuple(vec![entry.0.clone(), entry.1.clone()]),
            Ty::Text => Ty::Text,
            Ty::Object(class) | Ty::This(class) if self.python(class.0) => {
                let iter = self.member(o, "__iter__", false);
                match self.call(&iter, class.0, &[]) {
                    Ty::List(item) => (*item).clone(),
                    _ => Ty::Unknown,
                }
            }
            _ => Ty::Unknown,
        })
    }

    fn call(&mut self, callee: &Ty, file: usize, args: &[Id]) -> Ty {
        if !self.enter() {
            return Ty::Unknown;
        }
        let ty = match callee {
            // A function another one returns is called under a name that no
            // declaration or alias ties to it.
            Ty::Function(function, receiver) => match self.result(*function, *receiver) {
                Ty::Function(..) => Ty::Unknown,
                ty => ty,
            },
            Ty::Class(class) | Ty::ThisClass(class) if self.python(class.0) => {
                self.created(callee, *class)
            }
            Ty::Callable(f) => f.1.clone(),
            Ty::Global(name) => self.global_call(name, file, args),
            Ty::Method(m) => self.method_call(&m.0, &m.1, file, args),
            Ty::Or(parts) => Ty::any(parts.iter().map(|p| self.call(p, file, args))),
            _ => Ty::Unknown,
        };
        self.depth -= 1;
        ty
    }

    /// What a call of a declared function returns.
    fn result(&mut self, (file, id): Place, receiver: Option<Receiver>) -> Ty {
        let Some(facts) = self.facts(file) else {
            return Ty::Unknown;
        };
        let f = &facts.functions[id];
        if f.decorated {
            return Ty::Unknown;
        }
        let python = self.python(file);
        let this = receiver.map_or(Ty::Unknown, |r| match r.own {
            true => Ty::This(r.class),
            false => Ty::Object(r.class),
        });
        let value = match f.result {
            Some(ty) if matches!(facts.types[ty], Type::This) => this,
            Some(ty) => self.declared(&facts, file, ty, true),
            None if f.bodyless => return Ty::Unknown,
            None if f.generator => Ty::list(Ty::Unknown),
            None => {
                let returns: Vec<Ty> = f.returns.iter().map(|&r| self.expr(file, r)).collect();
                let value = Ty::any(returns);
                if receiver.is_none() && f.class.is_none() {
                    // A function in a method has the `this` around it.
                    value
                } else {
                    self.seen(&value, receiver)
                }
            }
        };
        if f.context_manager {
            return Ty::context(self.each(&value));
        }
        if f.is_async && !f.generator && (python || f.result.is_none()) {
            return Ty::promise(value);
        }
        value
    }

    /// Whether a type test in the function around a call can make the
    /// receiver's class another one that has the method too.
    fn narrowed(
        &mut self,
        facts: &Facts,
        file: usize,
        callee: Id,
        at: usize,
        to: Option<Place>,
    ) -> bool {
        let Expr::Member(object, method) = &facts.exprs[callee] else {
            return false;
        };
        let name = match &facts.exprs[*object] {
            Expr::Name { name, .. } | Expr::Member(_, name) => name,
            _ => return false,
        };
        let declared = self.expr(file, *object);
        let (starts, spans) = &facts.testing;
        let tests = spans
            .around(at)
            .filter_map(|i| facts.narrowed.get(&(name.clone(), starts[i])));
        for class in tests.flatten().take(WRITES) {
            let tested = self.expr(file, *class);
            let classes = match &tested {
                Ty::Tuple(classes) => classes.to_vec(),
                one => vec![one.clone()],
            };
            for class in classes {
                let Some(class) = class.class() else { continue };
                let lineage = self.lineage(class);
                let narrower = declared.parts().iter().any(|part| {
                    part.instance_of()
                        .is_some_and(|d| d != class && lineage.contains(&Some(d)))
                });
                if narrower
                    && (to.is_none()
                        || self.member(&Ty::Object(class), method, false).function() != to)
                {
                    return true;
                }
            }
        }
        false
    }
}

// Whether a loop around `site` repeats the write that ends at `at` before
// the use there, though not what is at `from`.
fn repeats(facts: &Facts, site: usize, at: usize, from: usize) -> bool {
    facts.loop_spans.around(site).any(|i| {
        let l = &facts.loops[i];
        l.contains(&at.saturating_sub(1)) && !l.contains(&from)
    })
}

// The members `name` of a class; Python reads a class's through its
// instances too.
fn members<'f>(
    class: &'f Class,
    name: &str,
    is_static: bool,
    any: bool,
) -> impl Iterator<Item = &'f Member> {
    class
        .members
        .get(name)
        .into_iter()
        .flatten()
        .filter(move |m| any || m.is_static == is_static)
}
