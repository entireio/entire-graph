//! Ruby `self.class.<name>` calls from instance methods, bound by an
//! allow-list. The call binds the singleton method `<name>` of the
//! enclosing class, or of the nearest superclass that defines it, only when
//! every class on that walk and every module mixed into one is a single
//! repository declaration (by lexical path, all reopenings counted) that
//! defines no hook, makes no metaprogramming call and calls on itself in
//! its body only the core helpers of `HELPERS`. Anything else binds nothing,
//! as before.
use super::*;
use crate::syntax::ruby_scopes::{self, join, leaf, Fact, Facts, Nesting, Owner, Written, HOOKS};
use std::sync::Arc;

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
    units: HashMap<Arc<str>, Unit<'a>>,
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
    leaves: HashMap<String, Vec<Arc<str>>>,
    /// Instance method ID to the (class path, name) it calls through
    /// `self.class`.
    calls: HashMap<&'a str, Vec<(Arc<str>, String)>>,
    pub(super) value_calls: HashMap<&'a str, Vec<(&'a Symbol, usize)>>,
    /// Ruby files whose content was read in full.
    read: HashSet<&'a str>,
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
                    "relation-phase scope parse failed; Ruby self.class calls get no edge".into();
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
    pub(super) fn finish<'f>(
        &mut self,
        mut ruby_files: impl Iterator<Item = &'f File>,
        failures: &mut Vec<Diagnostic>,
    ) {
        let mut pending = std::mem::take(&mut self.pending);
        if let Some(unread) = ruby_files.find(|f| !self.read.contains(f.path.as_str())) {
            if pending.iter().all(|(_, facts)| facts.calls.is_empty()) {
                return;
            }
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
            for &(from, to, site) in &facts.value_calls {
                if let (Some(caller), Some(target)) = (methods.get(&from), methods.get(&to)) {
                    if !caller.container_id.is_empty() && caller.container_id == target.container_id
                    {
                        self.value_calls
                            .entry(&caller.id)
                            .or_default()
                            .push((target, site));
                    }
                }
            }
            for (start, path, name) in &facts.calls {
                if let Some(method) = methods.get(start) {
                    let entry = self.calls.entry(method.id.as_str()).or_default();
                    entry.push((path.clone(), name.clone()));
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
    }
}
