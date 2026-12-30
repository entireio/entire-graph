//! Reads and writes of Python attributes. `syntax::python_fields` says what
//! each file's classes declare and which expression stands before each
//! attribute name; this pass follows those expressions through the modules
//! of the workspace to a class, and the class's bases to the field. A
//! receiver whose class nothing shows gives no edge, and neither does a
//! name that the class or a base defines as a method or property.
use super::*;
use crate::syntax::python_fields::{self as syntax, Access, Bound, Expr, Member, Receiver};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

// How far one receiver is followed, in nested steps and in all.
const DEPTH: usize = 24;
const STEPS: usize = 512;
// The deepest chain of bases, and the most classes, one lookup considers.
const BASES: usize = 48;
const LINE: usize = 256;

type Id = (usize, usize);

#[derive(Debug, Clone, PartialEq)]
enum Value {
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
    lines: RefCell<HashMap<Id, Rc<Vec<Id>>>>,
    steps: Cell<usize>,
}

/// Takes the Python field symbols out of each file while relations are
/// resolved. Python fields hold no code of their own, and the passes that
/// look for the declaration around a line would find a one-line field in
/// place of the method or class it stands in.
pub(crate) fn detach(inv: &mut Inventory) {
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

/// Puts the symbols `detach` took back where they were.
pub(crate) fn attach(inv: &mut Inventory) {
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
            lines: Default::default(),
            steps: Cell::new(0),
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
            let (class, skip) = match self.eval(i, &site.receiver, None, 0) {
                Some(Value::Class(id) | Value::Instance(id)) => (id, false),
                Some(Value::Super(id)) => (id, true),
                _ => continue,
            };
            let Some((id, Member::Field { .. })) = self.member(class, name, skip) else {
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
        let line = self.line(class, 0);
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

    // The order in which Python looks through a class and its bases. A base
    // outside the workspace is left out. Without a consistent order, only
    // the class itself counts.
    fn line(&self, id: Id, depth: usize) -> Rc<Vec<Id>> {
        if let Some(known) = self.lines.borrow().get(&id) {
            return known.clone();
        }
        let alone = Rc::new(vec![id]);
        // Also what a class based on itself finds.
        self.lines.borrow_mut().insert(id, alone.clone());
        if depth >= BASES {
            return alone;
        }
        let mut bases = Vec::new();
        for base in self.class(id).into_iter().flat_map(|c| &c.bases).flatten() {
            self.steps.set(self.steps.get().max(STEPS));
            if let Some(Value::Class(base)) = self.eval(id.0, base, None, 0) {
                if base != id && !bases.contains(&base) && bases.len() < BASES {
                    bases.push(base);
                }
            }
        }
        let mut queues: Vec<std::collections::VecDeque<Id>> = bases
            .iter()
            .map(|b| self.line(*b, depth + 1).iter().copied().collect())
            .collect();
        queues.push(bases.into_iter().collect());
        let mut out = vec![id];
        loop {
            queues.retain(|q| !q.is_empty());
            if queues.is_empty() || out.len() >= LINE {
                break;
            }
            let next = queues.iter().filter_map(|q| q.front()).find(|head| {
                !queues
                    .iter()
                    .any(|q| q.iter().skip(1).any(|other| other == *head))
            });
            let Some(&next) = next else {
                return alone;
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
        let out = Rc::new(out);
        self.lines.borrow_mut().insert(id, out.clone());
        out
    }

    fn eval(&self, file: usize, e: &Expr, own: Option<Id>, depth: usize) -> Option<Value> {
        if depth > DEPTH || self.steps.get() == 0 {
            return None;
        }
        self.steps.set(self.steps.get() - 1);
        let next = |e: &Expr| self.eval(file, e, own, depth + 1);
        match e {
            Expr::Name(name) => self.global(file, name, depth + 1),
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
            Expr::Call(function) => match next(function)? {
                Value::Class(id) => Some(Value::Instance(id)),
                Value::Function(file, result, own) => self.eval(file, &result, own, depth + 1),
                _ => None,
            },
            Expr::Any(all) => {
                let mut all = all.iter().map(next);
                let first = all.next()??;
                all.all(|v| v.as_ref() == Some(&first)).then_some(first)
            }
            Expr::Attr(object, name) => {
                let (class, skip, instance) = match next(object)? {
                    Value::Module(file, module) => {
                        return self.import(file, &module, Some(name), depth + 1)
                    }
                    Value::Class(id) => (id, false, false),
                    Value::Instance(id) if name == "__class__" => return Some(Value::Class(id)),
                    Value::Instance(id) => (id, false, true),
                    Value::Super(id) => (id, true, true),
                    Value::Function(..) => return None,
                };
                let (id, member) = self.member(class, name, skip)?;
                let value = |e: &Option<Expr>| self.eval(id.0, e.as_ref()?, Some(class), depth + 1);
                match member {
                    Member::Field { value: v, .. } => value(v),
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
        let key = (file, name.to_owned());
        if let Some(known) = self.globals.borrow().get(&key) {
            return known.clone();
        }
        let facts = self.files.get(file)?.as_ref()?;
        // A name bound through itself stays unknown.
        self.globals.borrow_mut().insert(key.clone(), None);
        let found = match facts.module.get(name) {
            Some(bounds) => {
                let mut all = bounds.iter().map(|bound| match bound {
                    Bound::Class(id) => Some(Value::Class((file, *id))),
                    Bound::Function(result) => Some(Value::Function(file, result.clone()?, None)),
                    Bound::Import(module, member) => {
                        self.import(file, module, member.as_deref(), depth + 1)
                    }
                    Bound::Value(value) => self.eval(file, value.as_ref()?, None, depth + 1),
                });
                let first = all.next().flatten();
                first.filter(|first| all.all(|v| v.as_ref() == Some(first)))
            }
            None if name.starts_with('_') || depth > DEPTH => None,
            None => {
                let mut found = facts
                    .stars
                    .iter()
                    .filter_map(|module| self.module(file, module))
                    .filter_map(|to| self.global(to, name, depth + 1));
                let first = found.next();
                first.filter(|first| found.all(|v| v == *first))
            }
        };
        self.globals.borrow_mut().insert(key, found.clone());
        found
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
            return None;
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

#[cfg(test)]
mod tests;
