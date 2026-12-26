//! Ruby `self.class.<name>` calls from instance methods, bound by an
//! allow-list. The call binds the singleton method `<name>` of the
//! enclosing class, or of the nearest superclass that defines it, only when
//! every class on that walk and every module mixed into one is a single
//! repository declaration (by lexical path, all reopenings counted) that
//! defines no hook and makes no metaprogramming call. Anything else binds
//! nothing, as before.
use super::*;
use crate::syntax::ruby_scopes::{self, join, leaf, Fact, Facts, Nesting, Owner, Written, HOOKS};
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
    /// Ruby files whose content was read in full.
    read: usize,
}

/// The classes every class inherits from, and the module they include.
const ROOTS: &[&str] = &["Object", "BasicObject", "Kernel"];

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
                self.read += 1;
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
    /// be checked against the allow-list and nothing binds.
    pub(super) fn finish(&mut self, ruby_files: usize) {
        let mut pending = std::mem::take(&mut self.pending);
        if self.read != ruby_files {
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
    /// alone: no reopening of `Object`, `BasicObject` or `Kernel`, nor
    /// top-level code, defines `class` or a hook or mixes in a module that
    /// is not plain.
    fn roots_allow(&self, name: &str) -> bool {
        let defined = |m: &String| m == "class" || HOOKS.contains(&m.as_str());
        ROOTS
            .iter()
            .flat_map(|root| [self.units.get(*root), self.by_name.get(*root)])
            .flatten()
            .all(|u| {
                !u.named.contains("class")
                    && !u.methods.iter().chain(&u.singletons).any(defined)
                    && self.plain_mixins(u, name, &mut HashSet::new())
            })
    }

    /// Whether a receiver-less call in the body of a walked class runs a
    /// singleton method the repository defines on the class's superclass
    /// chain, which may define `<name>`. A call to one the repository does
    /// not define, such as `has_many`, is taken as ordinary.
    fn macro_may_define(&self, walked: &[&str]) -> bool {
        let mut defined = HashSet::new();
        let mut path = walked[0];
        for _ in 0..32 {
            let Some(unit) = self.units.get(path) else {
                break;
            };
            defined.extend(&unit.singletons);
            match self.superclass(unit) {
                Some(parent) => path = parent,
                None => break,
            }
        }
        walked
            .iter()
            .any(|p| self.units[*p].macros.iter().any(|m| defined.contains(m)))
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
                    || self.macro_may_define(&walked)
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
            "  attr_accessor :x\n  has_many :things\n  validates :x\n  alias_method :size, :count"
        )));
        for body in [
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
        // On a superclass of the walk too, and through a macro it defines.
        assert!(!binds(&(sub("") + "class Base\n  class_eval { }\nend\n")));
        let macro_base = "class Root\n  def self.made(n)\n  end\nend\nclass Base < Root\n  def self.limit\n    1\n  end\nend\n\
                          class Other < Base\n  made :limit\n  def run\n    self.class.limit\n  end\nend\n";
        assert!(!binds(macro_base));
        assert!(binds(
            &macro_base.replace("made :limit", "unknown_macro :limit")
        ));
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
            classes.finish(budgets.len());
            (classes.calls.len(), failures)
        };
        let (bound, failures) = classes(&[None]);
        assert_eq!((bound, failures.len()), (1, 0));
        let (bound, failures) = classes(&[None, Some(&budget)]);
        assert_eq!(bound, 0);
        let [failure] = &failures[..] else {
            panic!("{failures:?}");
        };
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

    #[test]
    fn a_ruby_file_not_read_in_full_binds_none() {
        let a = other("");
        // A parse error, and UTF-8 with a stray byte, kept as it is.
        for b in [
            &b"class Unrelated\n  def (\nend\n"[..],
            b"# caf\xC3\xA9 \xC3\xA9 \xE9\nclass Unrelated\nend\n",
        ] {
            let inv = crate::inventory::fixture_bytes(&[("a.rb", a.as_bytes()), ("b.rb", b)]);
            assert!(inv.files.iter().all(|f| !f.skip));
            let edges = edges_of(inv, false);
            assert!(targets(&edges, "Other.run").is_empty(), "{b:?}: {edges:?}");
        }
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
}
