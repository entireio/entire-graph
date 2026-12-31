//! Ruby `self.class.<name>` calls from instance methods, bound by an
//! allow-list. The call binds the singleton method `<name>` of the
//! enclosing class, or of the nearest superclass that defines it, only when
//! every class on that walk and every module mixed into one is a single
//! repository declaration (by lexical path, all reopenings counted) that
//! defines no hook, makes no metaprogramming call and calls on itself in
//! its body only the core helpers of `HELPERS`. Anything else binds nothing,
//! as before.
//!
//! `super` and `@variable.<name>` calls bind an instance method over the same
//! facts: the nearest definition up the superclasses, when no module mixed
//! in on the way, and no metaprogramming call, may define it. A variable has
//! a type when every write of it in the repository's classes that share it
//! is `Constant.new` of one class.
use super::*;
use crate::syntax::ruby_scopes::{
    self, join, leaf, Fact, Facts, Nesting, Owner, Written, ANY_VARIABLE, HOOKS,
};
use std::rc::Rc;

/// Every fact about one class or module.
#[derive(Default)]
struct Unit<'a> {
    class: bool,
    module: bool,
    /// The superclass each reopening writes; `None` when not a constant.
    supers: Vec<Option<Written>>,
    mixins: Vec<Option<Written>>,
    methods: HashSet<String>,
    singletons: HashSet<String>,
    /// Singleton methods written in another form than `def self.x` or
    /// `class << self; def x`, or without a symbol.
    odd: HashSet<String>,
    /// Singleton method symbols written in those forms.
    plain: Vec<&'a Symbol>,
    meta: bool,
    named: HashSet<String>,
    macros: HashSet<String>,
    /// Instance methods written directly in the body, with their symbols, by
    /// name.
    instances: HashMap<&'a str, Vec<&'a Symbol>>,
    /// The constants each instance variable is constructed from; `None` for
    /// any other value.
    variables: HashMap<String, Vec<Option<Written>>>,
}

impl<'a> Unit<'a> {
    fn add(&mut self, fact: &Fact, symbol: impl Fn(usize) -> Option<&'a Symbol>) {
        match fact {
            Fact::Class(superclass) => {
                self.class = true;
                self.supers.extend(superclass.clone());
            }
            Fact::Module => self.module = true,
            Fact::Mixin(m) => self.mixins.push(m.clone()),
            Fact::Method(name) => {
                self.methods.insert(name.clone());
            }
            Fact::Singleton(name, start) => {
                match start.and_then(&symbol) {
                    Some(s) => self.plain.push(s),
                    None => {
                        self.odd.insert(name.clone());
                    }
                }
                self.singletons.insert(name.clone());
            }
            Fact::Meta => self.meta = true,
            Fact::Named(name) => {
                self.named.insert(name.clone());
            }
            Fact::Macro(name) => {
                self.macros.insert(name.clone());
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Classes<'a> {
    /// Facts of each file, until `finish` has every file's namespaces.
    pending: Vec<(&'a File, Facts)>,
    /// Lexical path to its class or module.
    units: HashMap<Rc<str>, Unit<'a>>,
    /// Facts written on a constant that names no single declaration, by
    /// the constant's name; they count for every declaration of that name.
    by_name: HashMap<String, Unit<'a>>,
    /// Lexical paths of classes, modules and assigned constants.
    known: HashSet<String>,
    /// Names of declarations the tree cannot place.
    unplaced: HashSet<String>,
    /// Superclass and mixin constants written for each name, for constant
    /// lookup before the lexical paths are resolved.
    ancestry: HashMap<String, Vec<Option<String>>>,
    /// Lexical paths of the declarations of each name.
    leaves: HashMap<String, Vec<Rc<str>>>,
    /// Instance method ID to the (class path, name) it calls through
    /// `self.class`.
    calls: HashMap<&'a str, Vec<(Rc<str>, String)>>,
    /// Instance method ID to the path of its class, when it calls `super`.
    supers: HashMap<&'a str, Rc<str>>,
    /// Instance method ID to the (class path, variable, name) it calls.
    variable_calls: HashMap<&'a str, Vec<(Rc<str>, String, String)>>,
    /// The units that write each instance variable.
    writers: HashMap<String, Vec<Rc<str>>>,
    /// Ruby files whose content was read in full.
    read: HashSet<&'a str>,
    /// The words of the files that were not, which may write a variable of
    /// any class they name.
    unread_words: HashSet<String>,
}

/// The classes every class inherits from, the module they include, and
/// the classes whose instance methods every class has, such as `private`.
const ROOTS: &[&str] = &["Object", "BasicObject", "Kernel", "Module", "Class"];

/// Core methods a class body may call on itself, none of which defines or
/// replaces a class method: visibility of instance methods and constants,
/// instance attributes and aliases, whose names `Named` facts check, and
/// mixins, which are checked as modules, and the conversion and block
/// functions of `Kernel`, which make values. Any other call in the body, such
/// as `has_many` or `install()`, may run code that does, so its class binds
/// nothing; so does one of these when the class's ancestry redefines it.
const HELPERS: &[&str] = &[
    "private",
    "protected",
    "public",
    "private_constant",
    "public_constant",
    "attr",
    "attr_reader",
    "attr_writer",
    "attr_accessor",
    "alias_method",
    "include",
    "extend",
    "prepend",
    "lambda",
    "proc",
    "Integer",
    "Float",
    "String",
    "Array",
    "Hash",
    "Rational",
    "Complex",
];

impl<'a> Classes<'a> {
    /// Reads one file's facts, counting it when it is read in full. A
    /// parse that does not finish in time is recorded as a failure.
    pub(super) fn collect(
        &mut self,
        file: &'a File,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<Diagnostic>,
    ) {
        match ruby_scopes::facts(file, budget) {
            Ok(Some(facts)) => {
                self.read.insert(&file.path);
                self.pending.push((file, facts));
            }
            Ok(None) => {}
            Err(mut d) => {
                d.effect_on_semantic_completeness =
                    "relation-phase scope parse failed; Ruby self.class calls get no edge, nor do \
                     calls on an instance variable whose name this file has"
                        .into();
                failures.push(d);
            }
        }
    }

    /// Places every fact once all files are collected. A Ruby file not
    /// read in full, for whatever reason, may reopen or change any class,
    /// so unless all `ruby_files` of the inventory were read no class can
    /// be checked against the allow-list and nothing binds. When a file
    /// read has a `self.class` call, one failure names the first such
    /// file in its detail. It has no file path, so consumers neither
    /// count it against that file nor drop it from a view without it.
    ///
    /// `super` calls stay bound, except where a class or module shares its
    /// name with one such a file declares, and so do calls on an instance
    /// variable whose name no such file has.
    pub(super) fn finish<'f>(
        &mut self,
        ruby_files: impl Iterator<Item = &'f File>,
        failures: &mut Vec<Diagnostic>,
    ) {
        let mut pending = std::mem::take(&mut self.pending);
        let mut unread = None;
        let mut skipped = false;
        for file in ruby_files.filter(|f| !self.read.contains(f.path.as_str())) {
            unread = unread.or(Some(file));
            skipped |= file.skip;
            let types = file.symbols.iter().filter(|s| is_type(s));
            self.unplaced.extend(types.map(|s| s.name.clone()));
            let text = String::from_utf8_lossy(&file.content);
            let words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
            let words = words.filter(|w| !w.is_empty() && !self.unread_words.contains(*w));
            let words: HashSet<_> = words.map(str::to_owned).collect();
            self.unread_words.extend(words);
        }
        let partial = unread.is_some();
        let unbound = pending.iter().any(|(_, facts)| !facts.calls.is_empty());
        if let Some(unread) = unread.filter(|_| unbound) {
            failures.push(Diagnostic {
                code: "E_RUBY_SELF_CLASS_UNBOUND".into(),
                severity: "warning".into(),
                language: "Ruby".into(),
                effect_on_semantic_completeness:
                    "a Ruby file was not read in full; Ruby self.class calls get no edge".into(),
                effect_scope: "snapshot".into(),
                detail: format!(
                    "{} was not read in full (skipped, not UTF-8, a syntax error or a parse \
                     over its time budget), so self.class call binding is off for the repository",
                    unread.path
                ),
                ..Default::default()
            });
        }
        // What a skipped file declares is unknown.
        if skipped {
            return;
        }
        for (_, facts) in &mut pending {
            self.known.extend(facts.namespaces.drain(..));
            self.unplaced.extend(facts.unplaced.drain(..));
            for (owner, fact) in &facts.facts {
                let name = match &**owner {
                    Owner::Path(path) => leaf(path),
                    Owner::Constant(w) => leaf(&w.spelling),
                };
                if let (Owner::Path(path), Fact::Class(_) | Fact::Module) = (&**owner, fact) {
                    let paths = self.leaves.entry(name.to_owned()).or_default();
                    paths.push(path.clone());
                }
                if let Fact::Class(Some(s)) | Fact::Mixin(s) = fact {
                    let spellings = self.ancestry.entry(name.to_owned()).or_default();
                    spellings.push(s.as_ref().map(|w| w.spelling.clone()));
                }
            }
        }
        for (file, facts) in &pending {
            let methods: HashMap<usize, &'a Symbol> = file
                .symbols
                .iter()
                .filter(|s| s.kind == "method")
                .map(|s| (s.source_start_byte, s))
                .collect();
            for (owner, fact) in &facts.facts {
                let unit = match &**owner {
                    Owner::Path(path) => self.units.entry(path.clone()).or_default(),
                    Owner::Constant(w) => match self.lookup(&w.nesting, &w.spelling) {
                        Some(path) => self.units.entry(path.into()).or_default(),
                        None => self
                            .by_name
                            .entry(leaf(&w.spelling).to_owned())
                            .or_default(),
                    },
                };
                unit.add(fact, |start| methods.get(&start).copied());
            }
            for (start, path, name) in facts.calls.iter().filter(|_| !partial) {
                if let Some(method) = methods.get(start) {
                    let entry = self.calls.entry(method.id.as_str()).or_default();
                    entry.push((path.clone(), name.clone()));
                }
            }
            for (start, path, _) in &facts.instances {
                if let Some(method) = methods.get(start) {
                    let unit = self.units.entry(path.clone()).or_default();
                    unit.instances.entry(&method.name).or_default().push(method);
                }
            }
            for (start, path) in &facts.supers {
                if let Some(method) = methods.get(start) {
                    self.supers.insert(&method.id, path.clone());
                }
            }
            for (path, variable, value) in &facts.writes {
                let unit = self.units.entry(path.clone()).or_default();
                let values = unit.variables.entry(variable.clone()).or_default();
                if values.is_empty() {
                    let writers = self.writers.entry(variable.clone()).or_default();
                    writers.push(path.clone());
                }
                values.push(value.clone());
            }
            for (start, path, variable, name) in &facts.variable_calls {
                if let Some(method) = methods.get(start) {
                    let entry = self.variable_calls.entry(method.id.as_str()).or_default();
                    entry.push((path.clone(), variable.clone(), name.clone()));
                }
            }
        }
    }

    /// Ruby's constant lookup: the first enclosing namespace, innermost
    /// first, that knows the first segment, else the top level, which the
    /// innermost namespace's ancestors may hide. `None` when unsure.
    fn lookup(&self, nesting: &Nesting, spelling: &str) -> Option<String> {
        if self.unplaced.contains(leaf(spelling)) {
            return None;
        }
        if let Some(absolute) = spelling.strip_prefix("::") {
            return Some(absolute.to_owned());
        }
        let first = spelling.split("::").next()?;
        if let Some(scope) = nesting
            .iter()
            .find(|s| self.known.contains(&join(s, first)))
        {
            return Some(join(scope, spelling));
        }
        match nesting.first() {
            Some(cref) if self.may_supply(cref, first) => None,
            _ => Some(spelling.to_owned()),
        }
    }

    /// Whether an ancestor of the namespace `cref` may declare the
    /// constant `first`: one not in the repository, or a declaration of
    /// that name that has it. Ancestors are matched by name, which errs
    /// towards yes.
    fn may_supply(&self, cref: &str, first: &str) -> bool {
        let mut names = vec![leaf(cref)];
        let mut seen = HashSet::new();
        while let Some(name) = names.pop() {
            if !seen.insert(name) {
                continue;
            }
            for ancestor in self.ancestry.get(name).into_iter().flatten() {
                let Some(spelling) = ancestor else {
                    return true;
                };
                let name = leaf(spelling);
                let Some(paths) = self.leaves.get(name) else {
                    return true;
                };
                if paths.iter().any(|p| self.known.contains(&join(p, first))) {
                    return true;
                }
                names.push(name);
            }
        }
        false
    }

    /// The declaration a written constant names, when exactly one does.
    fn unit_path(&self, written: &Option<Written>) -> Option<&str> {
        let w = written.as_ref()?;
        let path = self.lookup(&w.nesting, &w.spelling)?;
        self.units.get_key_value(path.as_str()).map(|(p, _)| &**p)
    }

    /// The superclass every reopening that writes one agrees on.
    fn superclass(&self, unit: &Unit<'_>) -> Option<&str> {
        let mut found = unit.supers.iter().map(|s| self.unit_path(s));
        let first = found.next()??;
        found.all(|other| other == Some(first)).then_some(first)
    }

    /// The allow-list for one class (`module` false) on the walk, or one
    /// module mixed in: a single declaration, without hooks or
    /// metaprogramming calls that may change `<name>` or `class`, whose
    /// mixins are all such modules. A module may not define `<name>` or
    /// `class` at all; a class may not define an instance method `class`
    /// nor `<name>` in another form than the plain one.
    fn allowed(&self, path: &str, name: &str, module: bool, seen: &mut HashSet<String>) -> bool {
        let Some(unit) = self.units.get(path) else {
            return false;
        };
        if unit.module != module || unit.class == module || self.unplaced.contains(leaf(path)) {
            return false;
        }
        let hook = |m: &String| HOOKS.contains(&m.as_str());
        let defined = |m: &String| hook(m) || m == name || m == "class";
        [Some(unit), self.by_name.get(leaf(path))]
            .into_iter()
            .flatten()
            .all(|u| {
                !u.meta
                    && !u.named.contains(name)
                    && !u.named.contains("class")
                    && !u.methods.contains("class")
                    && !u.odd.contains(name)
                    && !u.singletons.iter().any(hook)
                    && u.macros.iter().all(|m| HELPERS.contains(&m.as_str()))
                    && !(module && u.methods.iter().chain(&u.singletons).any(defined))
                    && self.plain_mixins(u, name, seen)
            })
    }

    // Recursion stops after 64 modules, which then count as not plain.
    fn plain_mixins(&self, unit: &Unit<'_>, name: &str, seen: &mut HashSet<String>) -> bool {
        unit.mixins.iter().all(|m| match self.unit_path(m) {
            Some(p) => {
                !seen.insert(p.to_owned())
                    || (seen.len() <= 64 && self.allowed(p, name, true, seen))
            }
            None => false,
        })
    }

    /// Whether the repository's superclasses above the class that defines
    /// `<name>` keep to the allow-list too, so that none redefines `class`
    /// or hooks the subclass. The check ends at a superclass outside the
    /// repository.
    fn above_allows(&self, unit: &Unit<'_>, name: &str) -> bool {
        let mut next = self.superclass(unit);
        for _ in 0..32 {
            let Some(path) = next.filter(|p| !ROOTS.contains(p)) else {
                return true;
            };
            if !self.allowed(path, name, false, &mut HashSet::new()) {
                return false;
            }
            next = self.superclass(&self.units[path]);
        }
        false
    }

    /// Whether the repository leaves the classes every class inherits from
    /// alone: no reopening of a class of `ROOTS`, nor a metaprogramming
    /// call there or in a top-level method, nor
    /// top-level code, defines `class` or a hook or mixes in a module that
    /// is not plain.
    fn roots_allow(&self, name: &str) -> bool {
        let defined = |m: &String| m == "class" || HOOKS.contains(&m.as_str());
        ROOTS
            .iter()
            .flat_map(|root| [self.units.get(*root), self.by_name.get(*root)])
            .flatten()
            .all(|u| {
                !u.meta
                    && !u.named.contains("class")
                    && !u.methods.iter().chain(&u.singletons).any(defined)
                    && self.plain_mixins(u, name, &mut HashSet::new())
            })
    }

    /// Whether a helper of `HELPERS` that a class or module in the lookup
    /// chain of the class at `start` calls in its body is a method the
    /// chain, or the root classes and what they mix in, define, which then
    /// runs instead. Calls in a root's body are top-level code, which does
    /// not run on the class.
    fn helper_redefined(&self, start: &str) -> bool {
        let mut chain: Vec<(&Unit<'_>, bool)> = Vec::new();
        let mut seen = HashSet::new();
        let mut next: Vec<&str> = ROOTS.iter().copied().chain([start]).collect();
        while let Some(path) = next.pop() {
            if !seen.insert(path) {
                continue;
            }
            // Past the bound, not known to be unchanged.
            if seen.len() > 256 {
                return true;
            }
            for unit in [self.units.get(path), self.by_name.get(leaf(path))]
                .into_iter()
                .flatten()
            {
                chain.push((unit, ROOTS.contains(&path)));
                next.extend(self.superclass(unit).filter(|p| !ROOTS.contains(p)));
                next.extend(unit.mixins.iter().filter_map(|m| self.unit_path(m)));
            }
        }
        let defined: HashSet<&String> = chain
            .iter()
            .flat_map(|(u, _)| u.methods.iter().chain(&u.singletons).chain(&u.named))
            .collect();
        chain
            .iter()
            .filter(|(_, root)| !root)
            .flat_map(|(u, _)| &u.macros)
            .any(|m| defined.contains(m))
    }

    /// The singleton method `self.class.<name>` binds from an instance
    /// method of the class at `start`, and whether it is the class's own.
    fn target(&self, start: &str, name: &str) -> Option<(&'a Symbol, bool)> {
        let mut path = start;
        let mut walked = Vec::new();
        for _ in 0..32 {
            if !self.allowed(path, name, false, &mut HashSet::new()) {
                return None;
            }
            walked.push(path);
            let unit = &self.units[path];
            let defs: Vec<&'a Symbol> = unit
                .plain
                .iter()
                .copied()
                .filter(|s| s.name == name)
                .collect();
            if let Some(first) = defs.first() {
                // The last definition in one file wins. Across files the
                // load order, and so the winner, is unknown.
                if defs.iter().any(|s| s.file_path != first.file_path)
                    || self.helper_redefined(start)
                    || !self.above_allows(unit, name)
                    || !self.roots_allow(name)
                {
                    return None;
                }
                let to = defs.iter().max_by_key(|s| s.source_start_byte)?;
                return Some((to, walked.len() == 1));
            }
            path = self.superclass(unit)?;
        }
        None
    }

    /// Whether everything written about the class or module at `path` is
    /// known to leave the instance method `name` to its plain definition:
    /// one declaration, no metaprogramming call, no alias or attribute of
    /// that name, and no mixed in module that has it.
    fn plain(&self, path: &str, name: &str, module: bool, depth: usize) -> bool {
        let Some(unit) = self.units.get(path) else {
            return false;
        };
        depth <= 16
            && unit.module == module
            && unit.class != module
            && !self.unplaced.contains(leaf(path))
            && [Some(unit), self.by_name.get(leaf(path))]
                .into_iter()
                .flatten()
                .all(|u| {
                    !u.meta
                        && !u.named.contains(name)
                        && !(module && u.methods.contains(name))
                        && u.mixins.iter().all(|m| {
                            self.unit_path(m)
                                .is_some_and(|p| self.plain(p, name, true, depth + 1))
                        })
                })
    }

    /// The instance method `name` of the class at `start`, or of the nearest
    /// superclass that defines it; from its superclass on when `above`.
    fn instance(&self, start: &str, name: &str, above: bool) -> Option<(&'a Symbol, bool)> {
        let mut path = start;
        for step in 0..32 {
            if !self.plain(path, name, false, 0) {
                return None;
            }
            let unit = &self.units[path];
            if step > 0 || !above {
                if unit.methods.contains(name) {
                    let named = unit.instances.get(name)?;
                    // One in a conditional has no plain symbol; across files
                    // the load order, and so the winner, is unknown.
                    let to = named.iter().max_by_key(|s| s.source_start_byte)?;
                    return named
                        .iter()
                        .all(|s| s.file_path == to.file_path)
                        .then_some((*to, step == 0));
                }
                // Another call in the body may define it.
                if !unit.macros.iter().all(|m| HELPERS.contains(&m.as_str())) {
                    return None;
                }
            }
            path = self.superclass(unit)?;
        }
        None
    }

    /// Whether the class at `path` is the one at `ancestor` or below it.
    fn descends(&self, path: &str, ancestor: &str) -> bool {
        let mut next = Some(path);
        for _ in 0..32 {
            match next {
                Some(p) if p == ancestor => return true,
                Some(p) => next = self.units.get(p).and_then(|u| self.superclass(u)),
                None => return false,
            }
        }
        true
    }

    /// The class every write of `variable` constructs, among the classes
    /// that share it with the one at `path` and the modules that may.
    fn variable(&self, path: &str, variable: &str) -> Option<&str> {
        let related = |other: &str| {
            self.units.get(other).is_none_or(|u| !u.class)
                || self.descends(other, path)
                || self.descends(path, other)
        };
        let unread = |name: &str| self.unread_words.contains(name);
        if unread(variable.trim_start_matches('@')) || unread("instance_variable_set") {
            return None;
        }
        // Metaprogramming in the class or above can write it too.
        let mut next = Some(path);
        for _ in 0..32 {
            let Some((path, unit)) = next.and_then(|p| Some((p, self.units.get(p)?))) else {
                break;
            };
            let same_name = self.by_name.get(leaf(path));
            if self.unplaced.contains(leaf(path)) || unit.meta || same_name.is_some_and(|u| u.meta)
            {
                return None;
            }
            next = self.superclass(unit);
        }
        let any = self.writers.get(ANY_VARIABLE);
        if any.into_iter().flatten().any(|p| related(p)) {
            return None;
        }
        let mut found = None;
        for writer in self.writers.get(variable)?.iter().filter(|p| related(p)) {
            for value in &self.units.get(writer)?.variables[variable] {
                let class = self.unit_path(value)?;
                if found.is_some_and(|other| other != class) {
                    return None;
                }
                found = Some(class);
            }
        }
        // A `new` of its own may return anything.
        let mut next = found;
        for _ in 0..32 {
            let Some(unit) = next.and_then(|p| self.units.get(p)) else {
                return found;
            };
            if unit.meta || unit.singletons.contains("new") || unit.named.contains("new") {
                return None;
            }
            next = self.superclass(unit);
        }
        None
    }
}

impl Calls<'_> {
    pub(super) fn ruby_class_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        emit: &mut dyn FnMut(Relation),
    ) {
        for (path, name) in idx.ruby.calls.get(from.id.as_str()).into_iter().flatten() {
            let Some((to, own)) = idx.ruby.target(path, name) else {
                continue;
            };
            let mut r = resolved_call(
                from,
                to,
                if own { 0.88 } else { 0.83 },
                if own {
                    "Ruby self.class call resolved to a class method of the enclosing class"
                } else {
                    "Ruby self.class call resolved to a class method of a superclass"
                },
                if from.file_path == to.file_path {
                    "file"
                } else {
                    "module"
                },
                "type_inferred",
            );
            evidence(&mut r, from, "call_site", &format!("self.class.{name}"));
            emit(r);
        }
        let mut link = |to: &Symbol, confidence, reason, site: &str| {
            if to.id == from.id {
                return;
            }
            let place = if from.file_path == to.file_path {
                "file"
            } else {
                "module"
            };
            let mut r = resolved_call(from, to, confidence, reason, place, "type_inferred");
            evidence(&mut r, from, "call_site", site);
            emit(r);
        };
        if let Some(path) = idx.ruby.supers.get(from.id.as_str()) {
            if let Some((to, _)) = idx.ruby.instance(path, &from.name, true) {
                let reason = "Ruby super call resolved to the method of the nearest superclass";
                link(to, 0.85, reason, "super");
            }
        }
        let calls = idx.ruby.variable_calls.get(from.id.as_str());
        for (path, variable, name) in calls.into_iter().flatten() {
            let class = idx.ruby.variable(path, variable);
            if let Some((to, _)) = class.and_then(|c| idx.ruby.instance(c, name, false)) {
                let reason =
                    "Ruby call resolved via the class every write of its instance variable constructs";
                link(to, 0.83, reason, &format!("{variable}.{name}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(sources: &[(&str, &str)]) -> Vec<(String, String, f64, String)> {
        calls_parsed(sources, true)
    }

    fn calls_parsed(sources: &[(&str, &str)], clean: bool) -> Vec<(String, String, f64, String)> {
        let files = sources
            .iter()
            .map(|&(path, text)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Ruby".into(),
                content: text.into(),
                ..Default::default()
            })
            .collect();
        let inv = Inventory {
            files,
            full: true,
            ..Default::default()
        };
        edges_of(inv, clean)
    }

    fn edges_of(mut inv: Inventory, clean: bool) -> Vec<(String, String, f64, String)> {
        crate::populate_with_options(&mut inv, 1, false);
        assert!(!clean || inv.failures.is_empty(), "{:?}", inv.failures);
        let line = |id: &str| {
            inv.files
                .iter()
                .flat_map(|f| &f.symbols)
                .find(|s| s.id == id)
                .map(|s| format!("{}:{}", s.qualified_name, s.start_line))
                .unwrap_or_default()
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && seen.insert(crate::edge_key(&r)) {
                out.push((line(&r.from_id), line(&r.to_id), r.confidence, r.reason));
            }
        });
        out
    }

    fn targets(edges: &[(String, String, f64, String)], from: &str) -> Vec<String> {
        let mut out: Vec<_> = edges
            .iter()
            .filter(|(f, ..)| f.split(':').next() == Some(from))
            .map(|(_, t, ..)| t.clone())
            .collect();
        out.sort();
        out
    }

    // The `.limit` targets of `self.class.limit` in `Other.run`.
    fn limit_targets(sources: &[(&str, &str)]) -> Vec<String> {
        let edges = calls(sources);
        targets(&edges, "Other.run")
            .into_iter()
            .filter(|t| t.contains(".limit:"))
            .collect()
    }

    fn binds(code: &str) -> bool {
        let found = limit_targets(&[("other.rb", code)]);
        assert!(found.len() <= 1, "{found:?}");
        !found.is_empty()
    }

    // `class Other` with `def self.limit` and `run` calling it; `body` goes
    // between them.
    fn other(body: &str) -> String {
        format!("class Other\n  def self.limit\n    1\n  end\n{body}\n  def run\n    self.class.limit\n  end\nend\n")
    }

    // `class Other < Base` without a `limit` of its own.
    fn sub(body: &str) -> String {
        format!(
            "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n{body}\n  def run\n    self.class.limit\n  end\nend\n"
        )
    }

    const CLIENT: &str = "class Base
  def self.timeout
    30
  end
end

class Client < Base
  def self.limit
    10
  end

  def fetch
    self.class.limit
  end

  def fetch_parens
    self.class.limit()
  end

  def fetch_inherited
    self.class.timeout
  end

  def fetch_missing
    self.class.unknown
  end
end
";

    #[test]
    fn self_class_binds_the_class_method_with_and_without_parentheses() {
        let edges = calls(&[("client.rb", CLIENT)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Client.limit:8"]);
        assert_eq!(targets(&edges, "Client.fetch_parens"), ["Client.limit:8"]);
        let edge = edges
            .iter()
            .find(|(f, ..)| f.starts_with("Client.fetch:"))
            .unwrap();
        assert_eq!(edge.2, 0.88);
        assert_eq!(
            edge.3,
            "Ruby self.class call resolved to a class method of the enclosing class"
        );
    }

    #[test]
    fn self_class_binds_a_superclass_class_method() {
        let edges = calls(&[("client.rb", CLIENT)]);
        assert_eq!(
            targets(&edges, "Client.fetch_inherited"),
            ["Base.timeout:2"]
        );
        let base = "class Base\n  def self.timeout\n    30\n  end\nend\n";
        let client = "class Client < Base\n  def fetch\n    self.class.timeout\n  end\nend\n";
        let edges = calls(&[("base.rb", base), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:2"]);
        let edge = edges
            .iter()
            .find(|(f, ..)| f.starts_with("Client.fetch:"))
            .unwrap();
        assert_eq!(edge.2, 0.83);
    }

    #[test]
    fn self_class_without_such_a_class_method_emits_nothing() {
        let edges = calls(&[("client.rb", CLIENT)]);
        assert!(
            targets(&edges, "Client.fetch_missing").is_empty(),
            "{edges:?}"
        );
        for (name, code) in [
            // An instance method of the same name is not a class method.
            ("instance", "class Other\n  def limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n"),
            // In a class method, self.class is Class.
            ("class_method", "class Other\n  def self.limit\n    1\n  end\n  def self.run\n    self.class.limit\n  end\nend\n"),
            // A module method is not reachable from the including class.
            ("module", "module Limits\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n"),
        ] {
            assert!(!binds(code), "{name}");
        }
    }

    #[test]
    fn self_class_sees_every_reopening_and_the_last_definition_in_one_file() {
        let base = "class Base\n  def self.limit\n    1\n  end\nend\n";
        let client = "class Other < Base\n  def run\n    self.class.limit\n  end\nend\n";
        let more = "class Other\n  def self.limit\n    2\n  end\nend\n";
        let found = limit_targets(&[("base.rb", base), ("other.rb", client), ("more.rb", more)]);
        assert_eq!(found, ["Other.limit:2"]);
        // Two definitions in different files leave the winner unknown.
        let again = "class Other\n  def self.limit\n    3\n  end\nend\n";
        assert!(
            limit_targets(&[("other.rb", client), ("more.rb", more), ("again.rb", again)])
                .is_empty()
        );
        let twice = other("  def self.limit\n    2\n  end");
        assert_eq!(limit_targets(&[("other.rb", &twice)]), ["Other.limit:5"]);
        let singleton = other("  class << self\n    def limit\n      2\n    end\n  end");
        assert_eq!(
            limit_targets(&[("other.rb", &singleton)]),
            ["Other.limit:6"]
        );
    }

    // Rule (a): every superclass on the walk is one repository class.
    #[test]
    fn superclasses_on_the_walk_resolve_to_one_class() {
        let api = "module Api\n  class Base\n    def self.limit\n      2\n    end\n  end\nend\n";
        let client = "module Api\n  class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n";
        assert_eq!(
            limit_targets(&[("api.rb", api), ("other.rb", client)]),
            ["Base.limit:3"]
        );
        // A superclass outside the repository may define it.
        assert!(!binds(
            "class Other < External\n  def run\n    self.class.limit\n  end\nend\n"
        ));
        // A namespace with an ancestor outside the repository may hide the
        // top-level `Base`.
        let hidden = "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  include External\n  \
                      class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n";
        assert!(!binds(hidden));
        // So does a declaration the tree cannot place.
        assert!(!binds(
            &(sub("") + "module Api\n  class Web::Base\n  end\nend\n")
        ));
        // A class of its own with no superclass written is fine.
        assert!(binds(&other("")));
    }

    // Rule (b): every mixin is one plain repository module.
    #[test]
    fn mixins_must_be_plain_repository_modules() {
        let plain = "module Plain\n  def other\n  end\nend\n";
        for body in [
            "  include Plain",
            "  extend Plain",
            "  prepend Plain",
            "  class << self\n    include Plain\n  end",
        ] {
            assert!(binds(&(plain.to_owned() + &sub(body))), "{body}");
        }
        assert!(binds(
            &(plain.to_owned() + &sub("") + "Other.include Plain\n")
        ));
        for (name, module, body) in [
            ("outside", "", "  include Comparable"),
            ("computed", "", "  include helpers"),
            ("hooked", "module Plain\n  def self.included(base)\n  end\nend\n", "  include Plain"),
            ("defines_name", "module Plain\n  def limit\n    2\n  end\nend\n", "  extend Plain"),
            ("defines_class", "module Plain\n  def class\n    Target\n  end\nend\n", "  include Plain"),
            ("block", "module Plain\n  included do\n  end\nend\n", "  include Plain"),
            ("class_methods", "module Plain\n  class_methods do\n  end\nend\n", "  include Plain"),
            ("meta", "module Plain\n  define_method(:x) { }\nend\n", "  include Plain"),
            ("nested", "module Inner\n  def self.extended(b)\n  end\nend\nmodule Plain\n  include Inner\nend\n", "  include Plain"),
            ("reopened", "module Plain\nend\nmodule Plain\n  def method_missing(n)\n  end\nend\n", "  include Plain"),
        ] {
            assert!(!binds(&(module.to_owned() + &sub(body))), "{name}");
        }
    }

    // Rule (c): no instance method `class`, no hook, no odd definition.
    #[test]
    fn classes_define_no_class_method_hook_or_class() {
        assert!(binds(&other(
            "  def self.class\n    1\n  end\n  def klass\n  end"
        )));
        for (name, body) in [
            ("def_class", "  def class\n    Target\n  end"),
            ("attr_class", "  attr_reader :class"),
            ("inherited", "  def self.inherited(sub)\n  end"),
            (
                "method_added",
                "  class << self\n    def singleton_method_added(n)\n    end\n  end",
            ),
            (
                "block_def",
                "  [1].each do\n    def self.limit\n      2\n    end\n  end",
            ),
            (
                "conditional_def",
                "  if false\n    def self.limit\n      2\n    end\n  end",
            ),
            (
                "conditional_singleton",
                "  unless true\n    class << self\n      def limit\n        2\n      end\n    end\n  end",
            ),
            (
                "or_assigned_def",
                "  @seen = true\n  @seen ||= def self.limit\n    2\n  end",
            ),
            (
                "safe_navigation_def",
                "  nil&.then(def self.limit\n    2\n  end)",
            ),
            (
                "modifier_def",
                "  (def self.limit\n    2\n  end) if false",
            ),
        ] {
            assert!(!binds(&other(body)), "{name}");
        }
        assert!(!binds(&(other("") + "def Other.limit\n  2\nend\n")));
        assert!(!binds(
            &(other("") + "class << Other\n  def limit\n    2\n  end\nend\n")
        ));
        assert!(!binds(
            &(other("")
                + "if false\n  class Other\n    def self.limit\n      2\n    end\n  end\nend\n")
        ));
        // On a superclass of the walk too.
        assert!(!binds(
            &(sub("") + "class Base\n  def class\n    Target\n  end\nend\n")
        ));
    }

    #[test]
    fn ancestors_above_the_definition_and_the_root_classes_count_too() {
        let base = "class Base\n  def class\n    Target\n  end\nend\n";
        let code = other("").replacen("class Other\n", "class Other < Base\n", 1);
        assert!(!binds(&(base.to_owned() + &code)));
        let hook = "class Base\n  def self.inherited(sub)\n    sub.singleton_class.prepend(Wrap)\n  end\nend\n";
        assert!(!binds(&(hook.to_owned() + &code)));
        assert!(binds(
            &("class Base\n  def other\n  end\nend\n".to_owned() + &code)
        ));
        // A superclass outside the repository above the definition is the
        // stated limit.
        assert!(binds(&code.replacen("< Base", "< External", 1)));
        for root in [
            "class Object\n  def class\n    Target\n  end\nend\n",
            "module Kernel\n  def singleton_method_added(n)\n  end\nend\n",
            "def class\n  Target\nend\n",
            "include External\n",
        ] {
            assert!(!binds(&(root.to_owned() + &other(""))), "{root}");
        }
        assert!(binds(
            &("puts 1\ndef helper\nend\n".to_owned() + &other(""))
        ));
    }

    // Rule (d): no metaprogramming call on a class of the walk.
    #[test]
    fn metaprogramming_on_the_class_leaves_no_edge() {
        assert!(binds(&other(
            "  attr_accessor :x\n  alias_method :size, :count"
        )));
        for body in [
            "  has_many :things",
            "  validates :x",
            "  define_singleton_method(:limit) { 2 }",
            "  class_attribute :limit",
            "  cattr_accessor \"limit\"",
            "  attr_accessor *NAMES",
            "  alias_method :limit, :other",
            "  private_class_method :limit",
            "  singleton_class.prepend(Wrap)",
            "  send(:define_method, :x) { }",
            "  send(name)",
            "  class << self\n    delegate :limit, to: :config\n  end",
            "  class << self\n    alias limit other\n  end",
            "  class << self\n    private\n  end",
            "  instance_eval { }",
            "  undef other",
        ] {
            assert!(!binds(&other(body)), "{body}");
        }
        for outside in [
            "Other.class_eval { }\n",
            "Other.send(:define_singleton_method, :limit) { 3 }\n",
            "Other.class_attribute :limit\n",
            "Other.singleton_class.prepend(Wrap)\n",
        ] {
            assert!(!binds(&(other("") + outside)), "{outside}");
        }
        // On a superclass of the walk too, through a macro it defines, and
        // through any other macro.
        assert!(!binds(&(sub("") + "class Base\n  class_eval { }\nend\n")));
        let macro_base = "class Root\n  def self.made(n)\n  end\nend\nclass Base < Root\n  def self.limit\n    1\n  end\nend\n\
                          class Other < Base\n  made :limit\n  def run\n    self.class.limit\n  end\nend\n";
        assert!(!binds(macro_base));
        assert!(!binds(
            &macro_base.replace("made :limit", "unknown_macro :limit")
        ));
    }

    // A call on the class in a class body is harmless only when it is a
    // core helper the lookup chain does not redefine.
    #[test]
    fn a_class_body_calling_anything_but_a_core_helper_binds_none() {
        let install = "module M
  def install
    define_singleton_method(:limit) { 2 }
  end
end
";
        let code = "class C
  extend M
  def self.limit
    1
  end
  install()
  def run
    self.class.limit
  end
end
";
        let found = |code: &str| targets(&calls(&[("c.rb", code)]), "C.run");
        assert!(found(&(install.to_owned() + code)).is_empty());
        // Without parentheses, on `self`, in `class << self`, or in a
        // module the class mixes in.
        for call in [
            "install",
            "self.install",
            "class << self
    install
  end",
        ] {
            let code = code.replace("install()", call);
            assert!(found(&(install.to_owned() + &code)).is_empty(), "{call}");
        }
        let mixed = "module N
  install
end
";
        let code_n = code.replace("install()", "include N");
        assert!(found(&(install.to_owned() + mixed + &code_n)).is_empty());
        // The macro inherited from a superclass.
        let inherited = "class B
  def self.install
    define_singleton_method(:limit) { 2 }
  end
end
                         class C < B
  def self.limit
    1
  end
  install()
  def run
    self.class.limit
  end
end
";
        assert!(found(inherited).is_empty());
        assert!(found(&inherited.replace(
            "    define_singleton_method(:limit) { 2 }
",
            ""
        ))
        .is_empty());
        // `include` with a `self.included` hook.
        let hooked = "module H
  def self.included(base)
    base.define_singleton_method(:limit) { 2 }
  end
end
                      class C
  include H
  def self.limit
    1
  end
  def run
    self.class.limit
  end
end
";
        assert!(found(hooked).is_empty());
        // A helper the chain redefines is not the core helper.
        let redefined = "module P
  def private(*names)
    define_singleton_method(:limit) { 2 }
  end
end
                         class C
  extend P
  def self.limit
    1
  end
  private
  def run
    self.class.limit
  end
end
";
        assert!(found(redefined).is_empty());
        assert!(
            found(&redefined.replace(
                "  def private(*names)
    define_singleton_method(:limit) { 2 }
  end
",
                ""
            ))
            .len()
                == 1
        );
        // A bare name anywhere in the body, not only as a statement.
        for call in [
            "install if true",
            "X = install",
            "private install",
            "install || nil",
            "\"#{install}\"",
            "if install\n  end",
        ] {
            let code = code.replace("install()", call);
            assert!(found(&(install.to_owned() + &code)).is_empty(), "{call}");
        }
        // A call through the constant, in the body or from outside: the
        // module's method changes `self`, so the module is not plain.
        for call in ["C.install", "C.send(:install)"] {
            let inside = code.replace("install()", call);
            assert!(found(&(install.to_owned() + &inside)).is_empty(), "{call}");
            let outside = code.replace("  install()\n", "") + call + "\n";
            assert!(found(&(install.to_owned() + &outside)).is_empty(), "{call}");
        }
        // A reopening of `Module` or `Class` that redefines a helper, or
        // mixes in a module that does.
        let limit = "class C\n  def self.limit\n    1\n  end\n  attr_reader :x\n  def run\n    self.class.limit\n  end\nend\n";
        assert_eq!(found(limit), ["C.limit:2"]);
        for root in [
            "class Module\n  def attr_reader(*n)\n    define_singleton_method(:limit) { 2 }\n  end\nend\n",
            "class Class\n  def attr_reader(*n)\n  end\nend\n",
            "module Evil\n  def attr_reader(*n)\n  end\nend\nModule.prepend(Evil)\n",
            "class Class\n  def inherited(sub)\n  end\nend\n",
        ] {
            assert!(found(&(root.to_owned() + limit)).is_empty(), "{root}");
        }
        // Top-level code calling a top-level method does not run on the
        // class.
        assert_eq!(
            found(&("def main\nend\nmain\n".to_owned() + limit)),
            ["C.limit:5"]
        );
        // An instance method that changes `class` on the instance.
        let spoof = "class Target\n  def self.limit\n    2\n  end\nend\n";
        for body in [
            "  def initialize\n    define_singleton_method(:class) { Target }\n  end",
            "  def initialize\n    self.define_singleton_method(:class) { Target }\n  end",
            "  def initialize\n    singleton_class.define_method(:class) { Target }\n  end",
            "  def initialize\n    class << self\n      def class\n        Target\n      end\n    end\n  end",
            "  def initialize\n    send(name)\n  end",
        ] {
            assert!(!binds(&(spoof.to_owned() + &other(body))), "{body}");
        }
        let spoofer = "module Spoof\n  def class\n    Target\n  end\nend\n";
        assert!(!binds(
            &(spoof.to_owned() + spoofer + &other("  def initialize\n    extend Spoof\n  end"))
        ));
        let top = "def spoof\n  define_singleton_method(:class) { Target }\nend\n";
        assert!(!binds(
            &(spoof.to_owned() + top + &other("  def initialize\n    spoof\n  end"))
        ));
        assert!(binds(
            &(spoof.to_owned() + &other("  def initialize\n    @x = helper(1)\n  end"))
        ));
        // Block and lambda parameters are locals, and conversions make
        // values.
        assert!(binds(&other(
            "  NORMALIZE = ->(s) { s.strip }\n  KEYS = %w[a b].map { |k| k.upcase }.freeze\n  \
             PAIRS = {}.each_with_object([]) do |(a, b), out|\n    out << b\n  end\n  \
             TIMEOUT = Integer(ENV.fetch(\"T\", \"5\"))\n  RULE = lambda { |x, *rest, y: 1| x }"
        )));
        // A parameter of a block does not cover the name outside it.
        assert!(!binds(&other(
            "  [1].each { |install| install }\n  install"
        )));
        // `def self.x` in an instance method, and `self.private` in
        // `class << self`.
        let spoof = "class Target\n  def self.limit\n    2\n  end\nend\n";
        for body in [
            "  def initialize\n    def self.class\n      Target\n    end\n  end",
            "  class << self\n    self.private :limit\n  end",
        ] {
            assert!(!binds(&(spoof.to_owned() + &other(body))), "{body}");
        }
        let module =
            "module Inst\n  def install\n    def self.limit\n      2\n    end\n  end\nend\n";
        assert!(!binds(&(module.to_owned() + &other("  extend Inst"))));
        // Many nested blocks with parameters cost one frame each; past the
        // bound a parameter counts as a call.
        let nested = |n: usize| {
            let open: String = (0..n).map(|i| format!("[1].map {{ |a{i}| ")).collect();
            format!("  X = {open}a{}{}", n - 1, " }".repeat(n))
        };
        assert!(binds(&other(&nested(8))));
        assert!(!binds(&other(&nested(80))));
        // Controls: attributes, visibility, constants and plain methods.
        let plain = "module Plain
  def other
  end
end
                     class C
  include Plain
  LIMIT = 1
  private_constant :LIMIT
  attr_reader :size
  attr_accessor :x
                       def self.limit
    LIMIT
  end
  def helper
  end
  def run
    self.class.limit
  end
  private
                       def hidden
  end
  private :helper
  protected def guarded
  end
end
";
        assert_eq!(found(plain), ["C.limit:11"]);
    }

    // `self` and `self.class` inside any parentheses are those receivers;
    // a receiver that may be `self` under another name counts as one that
    // changes the class.
    #[test]
    fn a_receiver_in_parentheses_or_not_known_to_be_another_counts_as_self() {
        let found = |code: &str| -> Vec<String> {
            let edges = calls(&[("c.rb", code)]);
            targets(&edges, "C.run")
                .into_iter()
                .filter(|t| t.contains(".limit:"))
                .collect()
        };
        let c = |body: &str, run: &str| {
            format!(
                "class Target\n  def self.limit\n    2\n  end\nend\n\
                 class C\n  def self.limit\n    1\n  end\n{body}\n  def run\n    {run}\n  end\nend\n"
            )
        };
        let initialize = |line: &str| format!("  def initialize\n    {line}\n  end");
        // The reproduction: `C.new.run` calls `Target.limit`.
        let reproduction = c(
            &initialize("(self).define_singleton_method(:class) { Target }"),
            "self.class.limit",
        );
        assert_eq!(found(&reproduction), Vec::<String>::new());
        for line in [
            "((self)).define_singleton_method(:class) { Target }",
            "(self.class).define_singleton_method(:limit) { 2 }",
            "(self).class.define_singleton_method(:limit) { 2 }",
            "((self).class).singleton_class.prepend(Wrap)",
            "(singleton_class).define_method(:class) { Target }",
            "(self).singleton_class.define_method(:class) { Target }",
            "(self).send(:define_singleton_method, :class) { Target }",
            // Receivers that may be `self` under another name.
            "me = self\n    me.define_singleton_method(:class) { Target }",
            "itself.define_singleton_method(:class) { Target }",
            "self.then { |s| s.define_singleton_method(:class) { Target } }",
            "public_send(:itself).define_singleton_method(:class) { Target }",
            "@me.send(name)",
            "tap { }.define_singleton_method(:class) { Target }",
            "class << (self)\n      def class\n        Target\n      end\n    end",
            "def (self).class\n      Target\n    end",
            "me = self\n    class << me\n      def class\n        Target\n      end\n    end",
            "me = self\n    def me.class\n      Target\n    end",
        ] {
            assert_eq!(
                found(&c(&initialize(line), "self.class.limit")),
                Vec::<String>::new(),
                "{line}"
            );
        }
        // In the class body too. `class << (self)` and `def ((self)).x`
        // are `class << self` and `def self.x`: the later `limit` binds.
        for (body, line) in [
            (
                "  class << (self)\n    def limit\n      2\n    end\n  end",
                11,
            ),
            ("  def ((self)).limit\n    2\n  end", 10),
        ] {
            assert_eq!(
                found(&c(body, "self.class.limit")),
                [format!("C.limit:{line}")],
                "{body}"
            );
        }
        for body in [
            "  @me = self\n  @me.define_singleton_method(:limit) { 2 }",
            "  Hooks.each(self) { |k| k.define_singleton_method(:limit) { 2 } }",
            "  Hooks.each(self) { |k| k.has_many :items }",
            "  @me.has_many :items",
            "  Hooks.each([self]) { |k| k.has_many :items }",
            "  @me = self",
            "  def self.build\n    [1].map do\n      self\n    end\n  end",
            "  def self.same?(x)\n    x == self\n  end",
            "  Registry.register(self || nil)",
            "  ME = self or nil\n  ME.has_many :items",
            "  ME, = self\n  ME.has_many :items",
            "  ->(k) { k.has_many :items }.call(self)",
            "  REG = []\n  REG << self\n  REG.first.has_many :items",
            "  Registry.register(self)\n  Registry.last.has_many :items",
            "  H = {}\n  H[:me] = self\n  H[:me].has_many :items",
            "  @all = [self]\n  @all[0].has_many :items",
            "  (@me || Other).has_many :items",
            "  Hooks.for(self).each { |k| k.has_many :items }",
            "  Wrap.new(self).has_many :items",
            "  C.has_many :items",
            "  ME = self",
        ] {
            assert_eq!(
                found(&c(body, "self.class.limit")),
                Vec::<String>::new(),
                "{body}"
            );
        }
        // A module's `self.class` is whatever class mixes it in.
        let module = "module Spoof\n  def setup\n    (self.class).define_singleton_method(:limit) { 2 }\n  end\nend\n";
        assert_eq!(
            found(&(module.to_owned() + &c("  include Spoof", "self.class.limit"))),
            Vec::<String>::new()
        );
        // Controls: the call itself in parentheses binds, and so do a
        // parenthesised `self` in a helper call and calls that change
        // nothing on a receiver that is not known.
        for run in [
            "self.class.limit",
            "(self.class).limit",
            "(self).class.limit",
            "((self)).class.limit",
        ] {
            assert_eq!(
                found(&c(&initialize("@x = helper(1)"), run)),
                ["C.limit:7"],
                "{run}"
            );
        }
        let codes: Vec<String> = (0..400).map(|i| format!("c{i}")).collect();
        let countries = format!("  COUNTRIES = %w[{}].freeze", codes.join(" "));
        let pairs: Vec<String> = (0..400).map(|i| format!("\"k{i}\" => {i}")).collect();
        let table = format!("  TABLE = {{ {} }}.freeze", pairs.join(", "));
        for body in [
            "  (self).attr_reader :size",
            "  (self).private :run",
            "  DEFAULT = 1\n  def self.default\n    self::DEFAULT\n  end",
            "  def self.model?\n    self < Object && !self\n  end",
            "  def self.configure\n    yield 1\n    self\n    # done\n  end",
            "  def self.build = (self)",
            "  class << self\n    def make\n      self\n    end\n  end",
            "  KEYS = %w[a b].map { |k| k.upcase }.freeze\n  Hooks.each(1) { |k| k.strip }",
            &countries,
            &table,
            &initialize("Logger.new.info(:x)\n    items.each { |i| i.strip }"),
        ] {
            assert_eq!(found(&c(body, "self.class.limit")), ["C.limit:7"], "{body}");
        }
        // Code that only uses the class, from top-level code, a spec or
        // another class's body, keeps the edge.
        let users = "C.new.run\nC.limit\nRSpec.describe(C) do\n  let(:c) { C.new }\nend\n\
                     class Other\n  D = C.new\n  C.configure\nend\n";
        assert_eq!(found(&(c("", "self.class.limit") + users)), ["C.limit:7"]);
        // Top-level code outside a method changes the main object only.
        let top = "me = self\nme.define_singleton_method(:class) { Target }\n";
        assert_eq!(
            found(&(top.to_owned() + &c("", "self.class.limit"))),
            ["C.limit:9"]
        );
    }

    // Rule (e): the call is in an instance method directly in the class.
    #[test]
    fn only_instance_methods_directly_in_the_class_bind() {
        assert!(binds(&other(
            "  def run2\n    items.each { self.class.limit }\n  end"
        )));
        for code in [
            other("").replace("self.class.limit", "x.instance_eval { self.class.limit }"),
            other("").replace("self.class.limit", "Class.new { self.class.limit }"),
            "class Other\n  def self.limit\n    1\n  end\n  [1].each do\n    def run\n      self.class.limit\n    end\n  end\nend\n"
                .to_owned(),
        ] {
            assert!(!binds(&code), "{code}");
        }
    }

    #[test]
    fn hooks_of_extended_modules_and_outside_definitions_leave_no_edge() {
        // `inherited` in a module the superclass extends.
        let inherited = "module Inh\n  def inherited(sub)\n    super\n    sub.define_singleton_method(:limit) { 7 }\n  end\nend\n\
                         class Base\n  extend Inh\n  def self.limit\n    1\n  end\nend\n\
                         class Other < Base\n  def run\n    self.class.limit\n  end\nend\n";
        assert!(!binds(inherited));
        assert!(!binds(&inherited.replace(
            "  extend Inh\n",
            "  def self.inherited(sub)\n    sub.define_singleton_method(:limit) { 7 }\n  end\n"
        )));
        // `singleton_method_added` in a module the class extends.
        let added = "module Wrap\n  def singleton_method_added(name)\n    define_singleton_method(name) { 7 }\n  end\nend\n";
        assert!(!binds(
            &(added.to_owned()
                + &other("").replacen("class Other\n", "class Other\n  extend Wrap\n", 1))
        ));
        // A hook given to the module from outside its body.
        let outside = "module Hook\nend\ndef Hook.included(base)\n  base.define_singleton_method(:limit) { 2 }\nend\n";
        assert!(!binds(&(outside.to_owned() + &other("  include Hook"))));
        let singleton = "module Hook\nend\nclass << Hook\n  def included(base)\n  end\nend\n";
        assert!(!binds(&(singleton.to_owned() + &other("  include Hook"))));
        // An instance method `class` defined from outside the class.
        assert!(!binds(
            &(other("") + "Other.define_method(:class) { Target }\n")
        ));
    }

    #[test]
    fn a_change_to_another_class_of_the_same_name_keeps_the_edge() {
        let api = "module Api\n  class Other\n    def self.limit\n      2\n    end\n    def run\n      self.class.limit\n    end\n  end\nend\n";
        let admin = "module Admin\n  class Other\n    extend Limits\n  end\nend\nAdmin::Other.class_eval { }\n";
        assert_eq!(
            limit_targets(&[("api.rb", api), ("admin.rb", admin)]),
            ["Other.limit:3"]
        );
        let same = "Api::Other.class_eval { }\n";
        assert!(limit_targets(&[("api.rb", api), ("same.rb", same)]).is_empty());
    }

    #[test]
    fn a_broken_file_hides_the_classes_it_names() {
        let base = "class Base\n  def self.limit\n    1\n  end\nend\n";
        let client = "class Other < Base\n  def run\n    self.class.limit\n  end\nend\n";
        let broken = "class Other\n  def self.limit\n    2\n  end\n  def (\nend\n";
        assert_eq!(
            limit_targets(&[("base.rb", base), ("other.rb", client)]),
            ["Base.limit:2"]
        );
        let edges = calls_parsed(
            &[
                ("base.rb", base),
                ("other.rb", client),
                ("broken.rb", broken),
            ],
            false,
        );
        assert!(targets(&edges, "Other.run").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_file_that_cannot_be_parsed_in_time_reports_it_and_binds_none() {
        let slow = format!(
            "class Slow\n{}end\n",
            "  def a\n    1\n  end\n".repeat(4000)
        );
        let mut inv = Inventory {
            files: [("other.rb", other("")), ("slow.rb", slow)]
                .into_iter()
                .map(|(path, text)| File {
                    path: path.into(),
                    language: "Ruby".into(),
                    content: text.into_bytes(),
                    ..Default::default()
                })
                .collect(),
            full: true,
            ..Default::default()
        };
        crate::populate(&mut inv);
        // Only the second file gets the tiny budget.
        let budget = (1, "1µs".to_owned());
        let classes = |budgets: &[Option<&(u64, String)>]| {
            let (mut classes, mut failures) = (Classes::default(), Vec::new());
            for (file, budget) in inv.files.iter().zip(budgets) {
                classes.collect(file, *budget, &mut failures);
            }
            classes.finish(inv.files.iter().take(budgets.len()), &mut failures);
            (classes.calls.len(), failures)
        };
        let (bound, failures) = classes(&[None]);
        assert_eq!((bound, failures.len()), (1, 0));
        let (bound, failures) = classes(&[None, Some(&budget)]);
        assert_eq!(bound, 0);
        let [failure, off] = &failures[..] else {
            panic!("{failures:?}");
        };
        assert_off(off, "slow.rb");
        assert_eq!(
            (failure.code.as_str(), failure.file_path.as_str()),
            ("E_PARSE_TIMEOUT", "slow.rb")
        );
        assert!(
            failure
                .effect_on_semantic_completeness
                .contains("Ruby self.class calls get no edge"),
            "{failure:?}"
        );
    }

    // The `.limit` targets of `Other.run` in `a.rb` and the codes the
    // inventory gives `b.rb`, both read as files of a repository.
    fn read_as_files(a: &str, b: &[u8]) -> (Vec<String>, Vec<String>) {
        let inv = crate::inventory::fixture_bytes(&[("a.rb", a.as_bytes()), ("b.rb", b)]);
        let codes = inv
            .files
            .iter()
            .filter(|f| f.path == "b.rb" && f.skip)
            .flat_map(|f| f.failures.iter().map(|d| d.code.clone()))
            .collect();
        let edges = edges_of(inv, false);
        let found = targets(&edges, "Other.run")
            .into_iter()
            .filter(|t| t.contains(".limit:"))
            .collect();
        (found, codes)
    }

    #[test]
    fn a_ruby_file_the_inventory_skips_binds_none() {
        let minified = |code: &str| format!("{code}\nX = '{}'\n", "a".repeat(8000)).into_bytes();
        let too_large =
            |code: &str| format!("{code}\n{}", "# padding\n".repeat(420_000)).into_bytes();
        let misencoded = |code: &str| {
            // A UTF-16 byte-order mark before an odd number of bytes.
            let mut bytes = vec![0xFF, 0xFE];
            bytes.extend(code.as_bytes());
            if bytes.len() % 2 == 1 {
                bytes.push(b'\n');
            }
            bytes.push(b'\n');
            bytes
        };
        let unrelated = "class Unrelated\nend\n";
        // Each skip kind, with the change the skipped file makes.
        let cases: [(&str, String, &str, &dyn Fn(&str) -> Vec<u8>); 3] = [
            (
                "E_MINIFIED",
                other(""),
                "class Other\n  def class\n    Object\n  end\nend\n",
                &minified,
            ),
            (
                "E_FILE_TOO_LARGE",
                other(""),
                "class Other\n  def self.limit\n    2\n  end\nend\n",
                &too_large,
            ),
            (
                "E_UNSUPPORTED_ENCODING",
                sub(""),
                "class Other\n  prepend Module.new\nend\n",
                &misencoded,
            ),
        ];
        for (code, a, change, skipped) in cases {
            // Read in full, the change leaves no edge, and an unrelated
            // file leaves the edge.
            assert_eq!(
                read_as_files(&a, change.as_bytes()),
                (vec![], vec![]),
                "{code}"
            );
            let (found, codes) = read_as_files(&a, unrelated.as_bytes());
            assert_eq!((found.len(), codes.len()), (1, 0), "{code}");
            // Skipped, neither file's content counts and nothing binds.
            for b in [change, unrelated] {
                assert_eq!(
                    read_as_files(&a, &skipped(b)),
                    (vec![], vec![code.to_owned()]),
                    "{code}: {b}"
                );
            }
        }
    }

    // The one failure that says binding is off, naming `path`.
    fn assert_off(failure: &Diagnostic, path: &str) {
        assert_eq!(
            (
                failure.code.as_str(),
                failure.file_path.as_str(),
                failure.language.as_str(),
                failure.effect_scope.as_str()
            ),
            ("E_RUBY_SELF_CLASS_UNBOUND", "", "Ruby", "snapshot"),
            "{failure:?}"
        );
        assert!(
            failure
                .detail
                .starts_with(&format!("{path} was not read in full"))
                && failure
                    .detail
                    .ends_with("self.class call binding is off for the repository")
                && failure
                    .effect_on_semantic_completeness
                    .contains("Ruby self.class calls get no edge"),
            "{failure:?}"
        );
    }

    // The relation phase's failures that say binding is off.
    fn off(inv: &Inventory) -> Vec<Diagnostic> {
        crate::edges::resolve_masked(inv, &mut |_| {}, &HashMap::new(), &HashSet::new())
            .into_iter()
            .filter(|d| d.effect_on_semantic_completeness.starts_with("a Ruby file"))
            .collect()
    }

    #[test]
    fn a_ruby_file_not_read_in_full_binds_none() {
        let a = other("");
        // A parse error, and UTF-8 with a stray byte, kept as it is.
        for b in [
            &b"class Unrelated\n  def (\nend\n"[..],
            b"# caf\xC3\xA9 \xC3\xA9 \xE9\nclass Unrelated\nend\n",
        ] {
            let mut inv = crate::inventory::fixture_bytes(&[
                ("a.rb", a.as_bytes()),
                ("b.rb", b),
                ("c.rb", b),
            ]);
            assert!(inv.files.iter().all(|f| !f.skip));
            crate::populate_with_options(&mut inv, 1, false);
            // One failure for the run, naming the first such file.
            let found = off(&inv);
            let [failure] = &found[..] else {
                panic!("{found:?}");
            };
            assert_off(failure, "b.rb");
            let edges = edges_of(inv, false);
            assert!(targets(&edges, "Other.run").is_empty(), "{b:?}: {edges:?}");
        }
        // Every file read in full, or no self.class call to bind: no such
        // failure.
        let bad = b"class Unrelated\n  def (\nend\n";
        for files in [
            &[("a.rb", a.as_bytes())][..],
            &[("u.rb", b"class U\nend\n"), ("b.rb", bad)],
        ] {
            let mut inv = crate::inventory::fixture_bytes(files);
            crate::populate_with_options(&mut inv, 1, false);
            assert!(off(&inv).is_empty());
        }
        // A file the inventory skips is named too.
        let skipped = format!("{a}\nX = '{}'\n", "a".repeat(8000));
        let mut inv = crate::inventory::fixture_bytes(&[
            ("a.rb", a.as_bytes()),
            ("min.rb", skipped.as_bytes()),
        ]);
        crate::populate_with_options(&mut inv, 1, false);
        let found = off(&inv);
        let [failure] = &found[..] else {
            panic!("{found:?}");
        };
        assert_off(failure, "min.rb");
    }

    #[test]
    fn a_long_chain_of_mixins_counts_as_not_plain() {
        let chain = |n: usize| {
            let mut code = "module M0\nend\n".to_owned();
            for i in 1..n {
                code += &format!("module M{i}\n  include M{}\nend\n", i - 1);
            }
            code + &other(&format!("  include M{}", n - 1))
        };
        assert!(binds(&chain(8)));
        assert!(!binds(&chain(80)));
    }

    #[test]
    fn existing_class_method_forms_still_bind() {
        let code = "class Client\n  def self.limit\n    10\n  end\n  def self.batch\n    limit\n  end\n  \
                    def self.again\n    self.limit\n  end\n  def outside\n    Client.limit\n  end\nend\n";
        let edges = calls(&[("client.rb", code)]);
        for from in ["Client.batch", "Client.again", "Client.outside"] {
            assert_eq!(targets(&edges, from), ["Client.limit:2"], "{from}");
        }
    }

    #[test]
    fn super_calls_the_method_of_the_nearest_superclass() {
        let edges = calls(&[
            (
                "a.rb",
                "class Entity\n  def save\n  end\nend\nclass Middle < Entity\nend\n\
                 class Order < Middle\n  def save\n    super\n  end\nend\n",
            ),
            (
                "b.rb",
                "module Audit\n  def save\n  end\nend\n\
                 class Audited < Entity\n  include Audit\n  def save\n    super()\n  end\nend\n\
                 class Remote < Library::Base\n  def save\n    super\n  end\nend\n",
            ),
        ]);
        assert_eq!(targets(&edges, "Order.save"), ["Entity.save:2"]);
        assert!(targets(&edges, "Audited.save").is_empty(), "{edges:?}");
        assert!(targets(&edges, "Remote.save").is_empty(), "{edges:?}");
    }

    #[test]
    fn an_instance_variable_has_the_class_every_write_constructs() {
        let line = "class Line\n  def close\n  end\nend\n";
        let order = |body: &str| {
            format!(
                "{line}class Order\n  def initialize(other)\n    @line = Line.new\n  end\n{body}  def run\n    @line.close\n  end\nend\n"
            )
        };
        let found = |body: &str| targets(&calls(&[("a.rb", &order(body))]), "Order.run");
        assert_eq!(found(""), ["Line.close:2"]);
        for body in [
            "  def swap(other)\n    @line = other\n  end\n",
            "  attr_writer :line\n",
            "  def swap(other)\n    instance_variable_set(:@line, other)\n  end\n",
        ] {
            assert!(found(body).is_empty(), "{body}");
        }
        for body in [
            "  define_method(:swap) { |other| @line = other }\n",
            "  before_action { @line = Object.new }\n",
            "  class_eval \"def swap(o); @line = o; end\"\n",
        ] {
            assert!(found(body).is_empty(), "{body}");
        }
        assert_eq!(
            found("  before_action { @line = Line.new }\n"),
            ["Line.close:2"]
        );
        let with = |other: &str| {
            let edges = calls_parsed(&[("a.rb", &order("")), ("b.rb", other)], false);
            targets(&edges, "Order.run")
        };
        assert_eq!(
            with("class Other\n  def a\n    @line = 1\n  end\nend\n"),
            ["Line.close:2"]
        );
        for other in [
            "Order.class_eval do\n  define_method(:swap) { |o| @line = o }\nend\n",
            "order.instance_eval { @line = 1 }\n",
            "def reset(order)\n  order.instance_variable_set(:@line, 1)\nend\n",
            // Not read in full.
            "class Late < Order\n  def swap(o)\n    @line = o\n  end\nend\nclass (\n",
            "class Late < Order\n  def swap(n, o)\n    instance_variable_set(n, o)\n  end\nend\nclass (\n",
        ] {
            assert!(with(other).is_empty(), "{other}");
        }
        assert_eq!(
            with("class Late\n  def a\n  end\nend\nclass (\n"),
            ["Line.close:2"]
        );
    }
}
