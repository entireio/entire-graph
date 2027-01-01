//! Reads and writes of Python attributes. `syntax::python_fields` says what
//! each file's classes declare and which expression stands before each
//! attribute name; this pass follows those expressions through the modules
//! of the workspace to a class, and the class's bases to the field. A
//! receiver whose class nothing shows gives no edge, and neither does a
//! name that the class or a base defines as a method or property.
use super::*;
use crate::syntax::python_fields::{
    self as syntax, Access, Bound, Expr, Member, Metaclass, Receiver,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

// How far one receiver is followed, in nested steps and in all.
const DEPTH: usize = 24;
const STEPS: usize = 512;
// The deepest chain of bases, and the most classes, one lookup considers.
const BASES: usize = 48;
const LINE: usize = 256;
// The evaluations one receiver may cost, those of base classes included.
const WORK: usize = 1 << 14;
// The most `import *` statements followed for one name.
const STARS: usize = 1 << 16;

type Id = (usize, usize);

fn enum_base(name: &str) -> bool {
    matches!(
        name,
        "Enum" | "IntEnum" | "StrEnum" | "ReprEnum" | "Flag" | "IntFlag"
    )
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    // Keep the identity of an imported enumeration base through aliases.
    EnumBase,
    /// The allocation method inherited from object.
    Allocator,
    Class(Id),
    Instance(Id),
    /// The bases of a class, `super()`.
    Super(Id),
    /// A module as the file with this index spells it.
    Module(usize, String),
    /// A function: its result, read in the file with this index, and the
    /// class it was reached through.
    Function(usize, Expr, Option<Id>),
}

pub(super) struct Fields<'p, 'a> {
    inv: &'a Inventory,
    modules: &'p modules::Modules<'a>,
    files: Vec<Option<syntax::Facts>>,
    sites: RefCell<HashMap<usize, Vec<syntax::Site>>>,
    // The symbol of each class, by file and position in its facts.
    classes: HashMap<Id, &'a Symbol>,
    fields: HashMap<(&'a str, &'a str), &'a Symbol>,
    globals: RefCell<HashMap<(usize, String), Option<Value>>>,
    imports: RefCell<HashMap<(usize, String), Option<usize>>>,
    // The modules of the workspace each file imports `*` from.
    stars: RefCell<HashMap<usize, Rc<Vec<Option<usize>>>>>,
    lines: RefCell<HashMap<Id, Rc<Vec<Id>>>>,
    bases: RefCell<HashMap<Id, Rc<Vec<Id>>>>,
    steps: Cell<usize>,
    work: Cell<usize>,
    // What is being looked up, with its place in that order.
    open: RefCell<HashMap<Lookup, usize>>,
    // The first place in that order that the answers since then depend on,
    // or 0 once a bound cut one short. An answer that depends on a place
    // before its own says nothing for another use, and is not kept.
    cut: Cell<usize>,
    // Whether the last name without an answer only led back to one that is
    // under way: it adds nothing, where any other such name is unknown.
    circular: Cell<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Lookup {
    Global(usize, String),
    Bases(Id),
}

const COMPLETE: usize = usize::MAX;

/// The files without their Python field symbols, for as long as this lives:
/// relations are resolved through it. Python fields hold no code of their
/// own, and the passes that look for the declaration around a line would
/// find a one-line field in place of the method or class it stands in.
/// However the resolution ends, the symbols are back afterwards.
pub(crate) struct Detached<'a>(&'a mut Inventory);

impl<'a> Detached<'a> {
    pub(crate) fn new(inv: &'a mut Inventory) -> Self {
        detach(inv);
        Self(inv)
    }
}

impl std::ops::Deref for Detached<'_> {
    type Target = Inventory;
    fn deref(&self) -> &Inventory {
        self.0
    }
}

impl std::ops::DerefMut for Detached<'_> {
    fn deref_mut(&mut self) -> &mut Inventory {
        self.0
    }
}

impl Drop for Detached<'_> {
    fn drop(&mut self) {
        attach(self.0);
    }
}

fn detach(inv: &mut Inventory) {
    for f in &mut inv.files {
        if f.language != "Python" || !f.symbols.iter().any(|s| s.kind == "field") {
            continue;
        }
        let symbols = std::mem::take(&mut f.symbols);
        for (i, s) in symbols.into_iter().enumerate() {
            if s.kind == "field" {
                f.python_fields.push((i, s));
            } else {
                f.symbols.push(s);
            }
        }
    }
}

// Puts the symbols `detach` took back where they were.
fn attach(inv: &mut Inventory) {
    for f in &mut inv.files {
        if f.python_fields.is_empty() {
            continue;
        }
        let mut rest = std::mem::take(&mut f.symbols).into_iter();
        for (i, s) in std::mem::take(&mut f.python_fields) {
            let missing = i.saturating_sub(f.symbols.len());
            f.symbols.extend(rest.by_ref().take(missing));
            f.symbols.push(s);
        }
        f.symbols.extend(rest);
    }
}

impl<'p, 'a> Fields<'p, 'a> {
    /// None when no Python class has a field, or every file's relations
    /// are replayed.
    pub(super) fn new(
        inv: &'a Inventory,
        modules: &'p modules::Modules<'a>,
        failures: &mut Vec<Diagnostic>,
    ) -> Option<Self> {
        let python = |f: &File| !f.skip && f.language == "Python";
        if !inv.full
            || !inv
                .files
                .iter()
                .any(|f| python(f) && !crate::incremental::reused(f))
        {
            return None;
        }
        let mut fields = HashMap::new();
        let mut wanted = HashSet::new();
        for (_, s) in inv.files.iter().flat_map(|f| &f.python_fields) {
            wanted.insert(s.name.as_str());
            fields.insert((s.container_id.as_str(), s.name.as_str()), s);
        }
        if fields.is_empty() {
            return None;
        }
        // Reading a file is independent of every other, so the reads share
        // the workers the declarations were parsed with.
        let next = std::sync::atomic::AtomicUsize::new(0);
        let micros = inv.scope_timeout.as_ref().map(|(micros, _)| *micros);
        let read = || {
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(f) = inv.files.get(i) else {
                    return out;
                };
                if python(f) {
                    let source = syntax::blanked(&f.content);
                    out.push((i, syntax::facts(&source, micros, &|n| wanted.contains(n))));
                }
            }
        };
        let mut files = Vec::new();
        files.resize_with(inv.files.len(), || None);
        let mut sites = HashMap::new();
        let mut late = Vec::new();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (1..inv.workers.max(1)).map(|_| scope.spawn(read)).collect();
            let mut done = read();
            for worker in workers {
                match worker.join() {
                    Ok(more) => done.extend(more),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            for (i, facts) in done {
                match facts {
                    Some(mut facts) => {
                        sites.insert(i, std::mem::take(&mut facts.sites));
                        files[i] = Some(facts);
                    }
                    None => late.push(i),
                }
            }
        });
        late.sort_unstable();
        failures.extend(late.into_iter().map(|i| {
            members::scope_timeout(
                &inv.files[i].path,
                inv.scope_timeout.as_ref(),
                "field reads and writes",
            )
        }));
        let mut classes = HashMap::new();
        for (i, facts) in files.iter().enumerate() {
            let Some(facts) = facts else { continue };
            // A class and the last class in it can end together, but not
            // under one name and start.
            let known: HashMap<_, _> = inv.files[i]
                .symbols
                .iter()
                .filter(|s| s.kind == "class")
                .map(|s| ((s.source_start_byte, s.source_end_byte), s))
                .collect();
            for (c, class) in facts.classes.iter().enumerate() {
                if let Some(s) = known.get(&(class.span.start, class.span.end)) {
                    classes.insert((i, c), *s);
                }
            }
        }
        Some(Self {
            inv,
            modules,
            files,
            sites: RefCell::new(sites),
            classes,
            fields,
            globals: Default::default(),
            imports: Default::default(),
            stars: Default::default(),
            lines: Default::default(),
            bases: Default::default(),
            steps: Cell::new(0),
            work: Cell::new(0),
            open: Default::default(),
            cut: Cell::new(COMPLETE),
            circular: Cell::new(false),
        })
    }

    /// The field reads and writes in the file with index `i`.
    pub(super) fn resolve(
        &self,
        i: usize,
        lines: &[usize],
        output: Option<&scip::Sites<'_>>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some(mut sites) = self.sites.borrow_mut().remove(&i) else {
            return;
        };
        sites.sort_by_key(|s| s.name.start);
        let file = &self.inv.files[i];
        let mut owners: Vec<_> = file
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "function" | "method" | "class"))
            .collect();
        owners.sort_by_key(|s| (s.source_start_byte, std::cmp::Reverse(s.source_end_byte)));
        let mut owners = owners.into_iter().peekable();
        let mut open: Vec<&Symbol> = Vec::new();
        let mut seen = HashSet::new();
        let text = |r: &std::ops::Range<usize>| {
            file.content
                .get(r.clone())
                .and_then(|t| std::str::from_utf8(t).ok())
        };
        for site in sites {
            let at = site.name.start;
            while let Some(s) = owners.next_if(|s| s.source_start_byte <= at) {
                open.retain(|o| o.source_end_byte > s.source_start_byte);
                open.push(s);
            }
            open.retain(|o| o.source_end_byte > at);
            // Code outside every declaration has no symbol to read for.
            let Some(from) = open.last() else { continue };
            let Some(name) = text(&site.name) else {
                continue;
            };
            self.steps.set(STEPS);
            self.work.set(WORK);
            self.cut.set(COMPLETE);
            let (class, skip) = match self.eval(i, &site.receiver, None, 0) {
                Some(Value::Class(id) | Value::Instance(id)) => (id, false),
                Some(Value::Super(id)) => (id, true),
                _ => continue,
            };
            let found = match site.class {
                Some(at) => self.private(class, (i, at), name, skip),
                None => self.member(class, name, skip),
            };
            let Some((id, Member::Field { .. })) = found else {
                continue;
            };
            let Some(to) = self
                .classes
                .get(&id)
                .and_then(|class| self.fields.get(&(class.id.as_str(), name)))
            else {
                continue;
            };
            let first = seen.insert((from.id.as_str(), site.access == Access::Write, &to.id));
            if !first && output.is_none() {
                continue;
            }
            let confidence = match site.source {
                Receiver::Own => 0.9,
                Receiver::Parameter => 0.83,
                Receiver::Other => 0.85,
            };
            let mut r = resolved_call(
                from,
                to,
                confidence,
                "field access resolved via inferred receiver type",
                if from.file_path == to.file_path {
                    "file"
                } else {
                    "module"
                },
                "type_inferred",
            );
            r.kind = match site.access {
                Access::Read => "READS_FIELD",
                Access::Write => "WRITES_FIELD",
            }
            .into();
            if let Some(output) = output {
                output.token(&r, name, at);
            }
            if !first {
                continue;
            }
            let line = lines.partition_point(|&start| start <= at);
            let detail = match text(&site.object).filter(|o| o.len() <= 80) {
                Some(object) => format!("{}.{name}", normalize(object)),
                None => name.to_owned(),
            };
            r.evidence.push(Evidence::new(
                "field_access",
                &file.path,
                line,
                line,
                &detail,
            ));
            emit(r);
        }
    }

    // The member an attribute of `class` names, and the class that has it.
    fn member(&self, class: Id, name: &str, skip: bool) -> Option<(Id, &Member)> {
        // Outside a class, `value.__name` is no private name of any class.
        if syntax::private(name) {
            return None;
        }
        let line = self.line(class);
        let mut found = line.iter().skip(usize::from(skip)).filter_map(|&id| {
            let member = self.class(id)?.members.get(name)?;
            Some((id, member))
        });
        let first = found.next()?;
        // The base an attribute leads to can itself lead further up.
        Some(found.fold(
            first,
            |found, base| {
                if found.1.yields(base.1) {
                    base
                } else {
                    found
                }
            },
        ))
    }

    fn class(&self, (file, class): Id) -> Option<&syntax::Class> {
        self.files.get(file)?.as_ref()?.classes.get(class)
    }

    // A private name in the code of the class `at`: its own member, when an
    // object of `class` is one of its objects.
    fn private(&self, class: Id, at: Id, name: &str, skip: bool) -> Option<(Id, &Member)> {
        let member = self.class(at)?.members.get(name)?;
        let line = self.line(class);
        line.iter()
            .skip(usize::from(skip))
            .any(|&id| id == at)
            .then_some((at, member))
    }

    // Whether one of a class and its bases in the workspace has one of
    // these members.
    fn defines(&self, class: Id, names: &[&str]) -> bool {
        self.line(class)
            .iter()
            .filter_map(|&id| self.class(id))
            .any(|c| names.iter().any(|&name| c.members.contains_key(name)))
    }

    // Follow aliases and inherited bases. Only use the spelling as a
    // fallback when the workspace cannot resolve the base.
    fn enumeration(&self, class: Id) -> bool {
        self.line(class).iter().any(|&id| {
            let bases = self.class(id).into_iter().flat_map(|c| &c.bases).flatten();
            bases.into_iter().any(|base| {
                let leaf = match base {
                    Expr::Attr(_, name) | Expr::Import(_, Some(name)) => name,
                    Expr::Name(name) | Expr::Captured(name, ..) => {
                        let bound = self.files[id.0].as_ref().and_then(|f| f.module.get(name));
                        match bound.map(Vec::as_slice) {
                            Some(
                                [syntax::ModuleBinding {
                                    value: Bound::Import(_, Some(member)),
                                    ..
                                }],
                            ) => member,
                            _ => name,
                        }
                    }
                    _ => return false,
                };
                match self.eval(id.0, base, None, 0) {
                    Some(Value::EnumBase) => true,
                    Some(_) => false,
                    None => {
                        enum_base(leaf)
                            || matches!(leaf.as_str(), "Choices" | "TextChoices" | "IntegerChoices")
                    }
                }
            })
        })
    }

    // Whether reading the class-level value of `member` through `object`
    // gives something else than that value: a descriptor answers for
    // itself, and a member of an enumeration is one of its objects.
    fn answers(&self, class: Id, member: &Member, value: &Value, instance: bool) -> bool {
        let Member::Field {
            origin: syntax::Origin::Class,
            class_value,
            annotated,
            ..
        } = member
        else {
            return false;
        };
        let descriptor = match value {
            Value::Instance(id) => {
                // Class lookup calls __get__(None, owner). Naming and binding
                // hooks alone only suggest replacement on instance access.
                self.defines(*id, &["__get__"])
                    || instance && !annotated && self.defines(*id, &["__set_name__", "bind"])
            }
            _ => false,
        };
        descriptor || *class_value && self.enumeration(class)
    }

    // Runs one lookup, and says whether its answer holds for every use.
    fn guarded<T>(&self, key: Lookup, run: impl FnOnce() -> T) -> (T, bool) {
        let outer = self.cut.replace(COMPLETE);
        let place = self.open.borrow().len() + 1;
        self.open.borrow_mut().insert(key.clone(), place);
        let found = run();
        self.open.borrow_mut().remove(&key);
        let cut = self.cut.get();
        let complete = cut >= place;
        self.cut.set(if complete { outer } else { outer.min(cut) });
        (found, complete)
    }

    // Whether a lookup is under way, on which the current one now depends.
    fn under_way(&self, key: &Lookup) -> bool {
        let place = self.open.borrow().get(key).copied();
        if let Some(place) = place {
            self.cut.set(self.cut.get().min(place));
        }
        place.is_some()
    }

    fn cut_short<T>(&self) -> Option<T> {
        self.cut.set(0);
        self.circular.set(false);
        None
    }

    // The bases of a class that are in the workspace.
    fn bases(&self, id: Id) -> Rc<Vec<Id>> {
        if let Some(known) = self.bases.borrow().get(&id) {
            return known.clone();
        }
        let key = Lookup::Bases(id);
        if self.under_way(&key) {
            return Default::default();
        }
        if self.open.borrow().len() >= BASES {
            self.cut_short::<()>();
            return Default::default();
        }
        // What one class is based on does not depend on who asks.
        let steps = self.steps.get();
        let (bases, complete) = self.guarded(key, || {
            let mut bases = Vec::new();
            for base in self.class(id).into_iter().flat_map(|c| &c.bases).flatten() {
                self.steps.set(STEPS);
                if let Some(Value::Class(base)) = self.eval(id.0, base, None, 0) {
                    if base != id && !bases.contains(&base) && bases.len() < BASES {
                        bases.push(base);
                    }
                }
            }
            Rc::new(bases)
        });
        self.steps.set(steps);
        if complete {
            self.bases.borrow_mut().insert(id, bases.clone());
        }
        bases
    }

    // The order in which Python looks through a class and its bases. A base
    // outside the workspace is left out. Without a consistent order, and
    // for classes based on each other, only the class itself counts.
    fn line(&self, id: Id) -> Rc<Vec<Id>> {
        if let Some(known) = self.lines.borrow().get(&id) {
            return known.clone();
        }
        struct Visit {
            id: Id,
            bases: Rc<Vec<Id>>,
            next: usize,
            // The first class still open that this one leads back to.
            low: usize,
        }
        let visit = |id: Id, at: usize| Visit {
            id,
            bases: self.bases(id),
            next: 0,
            low: at,
        };
        // Answers cut short count for this lookup only.
        let outer = self.cut.replace(COMPLETE);
        let mut lines: HashMap<Id, Rc<Vec<Id>>> = HashMap::new();
        let mut order = HashMap::from([(id, 0)]);
        let mut group = vec![id];
        let mut path = vec![visit(id, 0)];
        while let Some(top) = path.last_mut() {
            if let Some(&base) = top.bases.get(top.next) {
                top.next += 1;
                let known = self.lines.borrow().get(&base).cloned();
                if let Some(known) = known {
                    lines.insert(base, known);
                } else if let Some(&at) = order.get(&base) {
                    if !lines.contains_key(&base) {
                        top.low = top.low.min(at);
                    }
                } else {
                    let at = order.len();
                    order.insert(base, at);
                    group.push(base);
                    path.push(visit(base, at));
                }
                continue;
            }
            let Some(done) = path.pop() else { break };
            let at = order[&done.id];
            if done.low < at {
                if let Some(parent) = path.last_mut() {
                    parent.low = parent.low.min(done.low);
                }
                continue;
            }
            let from = group.iter().rposition(|&g| g == done.id).unwrap_or(0);
            let members = group.split_off(from);
            if members.len() > 1 {
                for id in members {
                    lines.insert(id, Rc::new(vec![id]));
                }
            } else {
                lines.insert(done.id, Rc::new(merge(done.id, &done.bases, &lines)));
            }
        }
        let found = lines.get(&id).cloned().unwrap_or_else(|| Rc::new(vec![id]));
        let cut = self.cut.get();
        if cut == COMPLETE {
            self.lines.borrow_mut().extend(lines);
        }
        self.cut.set(outer.min(cut));
        found
    }

    fn complete_bases(&self, id: Id, line: &[Id], expected: usize) -> bool {
        let bases = self.bases(id);
        bases.len() == expected && bases.iter().all(|id| line.contains(id))
    }

    // Only type.__call__ is known to delegate to the class allocator.
    // An explicit __new__ call bypasses this check.
    fn constructor(&self, class: Id, depth: usize) -> Option<Value> {
        let line = self.line(class);
        for &id in line.iter() {
            let current = self.class(id)?;
            if !self.complete_bases(id, &line, current.bases.len()) {
                return None;
            }
            let expr = match &current.metaclass {
                Metaclass::Inherited => continue,
                Metaclass::Unknown => return None,
                Metaclass::Explicit(expr) => expr,
            };
            let Value::Class(meta) = self.eval(id.0, expr, None, depth + 1)? else {
                return None;
            };
            self.default_metaclass_call(meta)?;
        }
        self.allocator(class, false)
    }

    fn default_metaclass_call(&self, meta: Id) -> Option<()> {
        let line = self.line(meta);
        let mut rooted = false;
        for &id in line.iter() {
            let current = self.class(id)?;
            if current.members.contains_key("__call__") || current.members.contains_key("__new__") {
                return None;
            }
            let builtin = current.bases.contains(&Some(Expr::BuiltinType));
            rooted |= builtin;
            if !self.complete_bases(id, &line, current.bases.len() - usize::from(builtin)) {
                return None;
            }
        }
        rooted.then_some(())
    }

    // Calling a class and looking up its __new__ must agree on the
    // allocator. An opaque override or missing base can hide the result.
    fn allocator(&self, class: Id, skip: bool) -> Option<Value> {
        let line = self.line(class);
        for &id in line.iter() {
            let current = self.class(id)?;
            if !(skip && id == class) {
                if let Some(member) = current.members.get("__new__") {
                    return match member {
                        Member::Allocator => Some(Value::Allocator),
                        Member::Method(Some(result)) => {
                            Some(Value::Function(id.0, result.clone(), Some(class)))
                        }
                        _ => None,
                    };
                }
            }
            if !self.complete_bases(id, &line, current.bases.len()) {
                return None;
            }
        }
        Some(Value::Allocator)
    }

    fn eval(&self, file: usize, e: &Expr, own: Option<Id>, depth: usize) -> Option<Value> {
        if depth > DEPTH || self.steps.get() == 0 || self.work.get() == 0 {
            return self.cut_short();
        }
        self.steps.set(self.steps.get() - 1);
        self.work.set(self.work.get() - 1);
        let next = |e: &Expr| self.eval(file, e, own, depth + 1);
        match e {
            Expr::BuiltinType => None,
            Expr::Name(name) => self.global(file, name, depth + 1),
            Expr::Captured(name, count, stars) => {
                self.module_value(file, name, *count, *stars, depth + 1)
            }
            Expr::Import(module, member) => self.import(file, module, member.as_deref(), depth + 1),
            Expr::Class(id) => Some(Value::Class((file, *id))),
            Expr::Super(id) => Some(Value::Super((file, *id))),
            Expr::Own => own.map(Value::Instance),
            Expr::Of(class) => match next(class)? {
                Value::Class(id) => Some(Value::Instance(id)),
                _ => None,
            },
            Expr::Generic(class) => match next(class)? {
                class @ Value::Class(_) => Some(class),
                _ => None,
            },
            Expr::Returns(result) => Some(Value::Function(file, (**result).clone(), own)),
            Expr::Call(function) | Expr::New(function, _) => {
                let callable = match next(function)? {
                    Value::Class(class) => match self.constructor(class, depth)? {
                        Value::Allocator => return Some(Value::Instance(class)),
                        method => method,
                    },
                    other => other,
                };
                match callable {
                    Value::Allocator => {
                        let Expr::New(_, class) = e else { return None };
                        let Value::Class(id) = next(class)? else {
                            return None;
                        };
                        Some(Value::Instance(id))
                    }
                    Value::Function(file, result, own) => self.eval(file, &result, own, depth + 1),
                    _ => None,
                }
            }
            Expr::Any(all) => {
                let mut all = all.iter().map(next);
                let first = all.next()??;
                all.all(|v| v.as_ref() == Some(&first)).then_some(first)
            }
            Expr::Attr(object, name) | Expr::Private(object, _, name) => {
                let (class, skip, instance) = match next(object)? {
                    Value::Module(file, module) => {
                        return self.import(file, &module, Some(name), depth + 1)
                    }
                    Value::Class(id) => (id, false, false),
                    Value::Instance(id) if name == "__class__" => return Some(Value::Class(id)),
                    Value::Instance(id) => (id, false, true),
                    Value::Super(id) => (id, true, true),
                    Value::EnumBase | Value::Allocator | Value::Function(..) => return None,
                };
                let (id, member) = match e {
                    Expr::Private(_, at, _) => self.private(class, (file, *at), name, skip)?,
                    _ if name == "__new__" => return self.allocator(class, skip),
                    _ => self.member(class, name, skip)?,
                };
                let value = |e: &Option<Expr>| self.eval(id.0, e.as_ref()?, Some(class), depth + 1);
                match member {
                    Member::Field {
                        value: v,
                        annotated,
                        ..
                    } => {
                        let inferred = value(v)?;
                        // A write can target the base field without declaring a
                        // new one. Resolve each intervening assignment in its
                        // own module, stopping at the selected declaration.
                        if !annotated && class != id && !syntax::private(name) {
                            for &base in self
                                .line(class)
                                .iter()
                                .skip(usize::from(skip))
                                .take_while(|&&base| base != id)
                            {
                                let branch = self.class(base)?;
                                if branch.updates.contains(name) {
                                    return None;
                                }
                                let Some(Member::Field {
                                    value,
                                    neutral: false,
                                    ..
                                }) = branch.members.get(name)
                                else {
                                    continue;
                                };
                                let assigned =
                                    self.eval(base.0, value.as_ref()?, Some(class), depth + 1)?;
                                if assigned != inferred {
                                    return None;
                                }
                            }
                        }
                        (!self.answers(id, member, &inferred, instance)).then_some(inferred)
                    }
                    Member::Property(v) if instance => value(v),
                    Member::Method(Some(result)) => {
                        Some(Value::Function(id.0, result.clone(), Some(class)))
                    }
                    Member::Class(inner) => Some(Value::Class((id.0, *inner))),
                    _ => None,
                }
            }
        }
    }

    // A top-level name of a module. Every statement that binds it must lead
    // to the same thing.
    fn global(&self, file: usize, name: &str, depth: usize) -> Option<Value> {
        self.circular.set(false);
        let key = (file, name.to_owned());
        if let Some(known) = self.globals.borrow().get(&key) {
            return known.clone();
        }
        // A name bound through itself stays unknown.
        let lookup = Lookup::Global(file, name.to_owned());
        if self.under_way(&lookup) {
            self.circular.set(true);
            return None;
        }
        let facts = self.files.get(file)?.as_ref()?;
        let count = facts.module.get(name).map_or(0, Vec::len);
        let (found, complete) = self.guarded(lookup, || {
            self.module_value(file, name, count, facts.stars.len(), depth)
        });
        if complete {
            self.globals.borrow_mut().insert(key, found.clone());
        }
        found
    }

    // Captured expressions use a prefix of the same binding history as
    // function globals. Only later wildcard imports can replace a name.
    fn module_value(
        &self,
        file: usize,
        name: &str,
        count: usize,
        stars: usize,
        depth: usize,
    ) -> Option<Value> {
        if depth > DEPTH {
            return self.cut_short();
        }
        let facts = self.files[file].as_ref()?;
        let bindings = facts.module.get(name).map_or(&[][..], Vec::as_slice);
        let (bounds, pending) =
            syntax::ModuleBinding::visible(bindings, count, stars, !facts.stars.is_empty())?;
        if !pending.is_empty() {
            if let Some(value) = self.star(file, name, pending, depth).ok()? {
                return Some(value);
            }
        }
        let mut all = bounds.iter().map(|binding| match &binding.value {
            Bound::Class(id) => Some(Value::Class((file, *id))),
            Bound::Function(result) => Some(Value::Function(file, result.clone()?, None)),
            Bound::Import(module, member) => {
                self.import(file, module, member.as_deref(), depth + 1)
            }
            Bound::Value(value) => self.eval(file, value.as_ref()?, None, depth + 1),
        });
        let first = all.next().flatten();
        let found = first.filter(|first| all.all(|v| v.as_ref() == Some(first)));
        if !bounds.is_empty()
            && !matches!(
                bounds,
                [syntax::ModuleBinding {
                    value: Bound::Import(..),
                    ..
                }]
            )
        {
            self.circular.set(false);
        }
        found
    }

    // A name that `import *` brings into a module: what every module that
    // binds it, on the way there, agrees on. Modules can import each other,
    // and one that takes the name from where it is asked for has no say.
    // Only proven absence permits fallback to the explicit binding.
    fn star(
        &self,
        file: usize,
        name: &str,
        range: std::ops::Range<usize>,
        depth: usize,
    ) -> Result<Option<Value>, ()> {
        let mut seen = HashSet::from([file]);
        let mut next = vec![file];
        let mut left = STARS;
        let mut found: Option<Value> = None;
        let mut circular = false;
        while let Some(at) = next.pop() {
            let facts = self.files[at].as_ref().ok_or(())?;
            // Apply the export rule at every hop, including re-exports.
            // The importing file's own __all__ only affects its consumers.
            if at != file {
                match &facts.all {
                    Some(names) if !names.contains(name) => continue,
                    Some(_) if !facts.module.contains_key(name) && facts.stars.is_empty() => {
                        return Err(())
                    }
                    None if facts.module.contains_key("__all__") => return Err(()),
                    None if name.starts_with('_') => continue,
                    _ => {}
                }
            }
            if at != file && facts.module.contains_key(name) {
                if !facts.module[name].iter().any(|binding| binding.direct) {
                    return Err(());
                }
                let Some(value) = self.global(at, name, depth + 1) else {
                    if !self.circular.get() {
                        return Err(());
                    }
                    circular = true;
                    continue;
                };
                if found.as_ref().is_some_and(|found| *found != value) {
                    self.circular.set(false);
                    return Err(());
                }
                found = Some(value);
                continue;
            }
            let known = self.stars.borrow().get(&at).cloned();
            let stars = known.unwrap_or_else(|| {
                let to: Vec<_> = facts
                    .stars
                    .iter()
                    .map(|m| self.module(at, m.as_ref()?))
                    .collect();
                let to = Rc::new(to);
                self.stars.borrow_mut().insert(at, to.clone());
                to
            });
            let stars = if at == file {
                &stars[range.clone()]
            } else {
                &stars[..]
            };
            left = left.saturating_sub(stars.len());
            if left == 0 {
                return self.cut_short().ok_or(());
            }
            for &to in stars {
                let to = to.ok_or(())?;
                if seen.insert(to) {
                    next.push(to);
                }
            }
        }
        self.circular.set(circular);
        Ok(found)
    }

    fn module(&self, file: usize, module: &str) -> Option<usize> {
        let key = (file, module.to_owned());
        if let Some(known) = self.imports.borrow().get(&key) {
            return *known;
        }
        let found = self
            .modules
            .resolve(&self.inv.files[file].path, module)
            .map(|found| found.0);
        self.imports.borrow_mut().insert(key, found);
        found
    }

    // `from module import member`, or the module itself.
    fn import(
        &self,
        file: usize,
        module: &str,
        member: Option<&str>,
        depth: usize,
    ) -> Option<Value> {
        if depth > DEPTH {
            return self.cut_short();
        }
        let Some(member) = member else {
            return Some(Value::Module(file, module.to_owned()));
        };
        if let Some(to) = self.module(file, module) {
            let bound = self.files[to]
                .as_ref()
                .is_some_and(|facts| facts.module.contains_key(member));
            let found = self.global(to, member, depth + 1);
            if bound || found.is_some() {
                return found;
            }
        } else if module == "enum" && enum_base(member) {
            return Some(Value::EnumBase);
        }
        // `from package import module`.
        let inner = if module.ends_with('.') {
            format!("{module}{member}")
        } else {
            format!("{module}.{member}")
        };
        self.module(file, &inner)?;
        Some(Value::Module(file, inner))
    }
}

// The bases' orders merged into that of `id`.
fn merge(id: Id, bases: &[Id], lines: &HashMap<Id, Rc<Vec<Id>>>) -> Vec<Id> {
    let line = |b: &Id| lines.get(b).map_or(&[][..], |l| l.as_slice());
    if let [base] = bases {
        let above = line(base).iter().copied().filter(|&b| b != id);
        return std::iter::once(id).chain(above).take(LINE).collect();
    }
    let mut queues: Vec<std::collections::VecDeque<Id>> = bases
        .iter()
        .map(|b| line(b).iter().copied().collect())
        .collect();
    queues.push(bases.iter().copied().collect());
    let mut out = vec![id];
    loop {
        queues.retain(|q| !q.is_empty());
        if queues.is_empty() || out.len() >= LINE {
            return out;
        }
        let next = queues.iter().filter_map(|q| q.front()).find(|head| {
            !queues
                .iter()
                .any(|q| q.iter().skip(1).any(|other| other == *head))
        });
        let Some(&next) = next else {
            return vec![id];
        };
        for q in &mut queues {
            if q.front() == Some(&next) {
                q.pop_front();
            }
        }
        if !out.contains(&next) {
            out.push(next);
        }
    }
}

#[cfg(test)]
#[path = "field_tests.rs"]
mod tests;
