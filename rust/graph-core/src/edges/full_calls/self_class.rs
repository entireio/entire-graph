//! Ruby `self.class.<name>` calls from instance methods. The receiver is
//! the enclosing class, so the call binds a class method of that class or
//! of a known superclass, and nothing else. A class is identified by its
//! lexical path, so every reopening contributes, and a change made
//! elsewhere is matched to the class its constant resolves to. Superclasses
//! come from the class headers in the syntax tree, since the shared
//! hierarchy records no Ruby superclass.
use super::*;
use crate::syntax::ruby_scopes::{self, Facts, Mix, Site};

/// A mixed-in module: its lexical path, or, when the constant cannot be
/// resolved to one, the name without its scope.
#[derive(Clone)]
enum Target {
    Path(String),
    Unresolved(Option<String>),
    /// Not placed yet: the lexical scopes, innermost first, and the constant.
    Written(Vec<String>, String),
}

#[derive(Default)]
struct Group<'a> {
    /// Class symbol IDs of every reopening.
    ids: Vec<&'a str>,
    /// (namespace, spelling) of each superclass a reopening names.
    supers: Vec<(Vec<String>, String)>,
    /// (reopening ID, call start, kind, module) of each mixin.
    mixins: Vec<(Option<&'a str>, usize, Mix, Target)>,
    /// (reopening ID, call start, method) of each body call that names a
    /// method, such as `class_attribute :limit`.
    named: Vec<(Option<&'a str>, usize, String)>,
    /// A reopening defines an instance method named `class`.
    defines_class: bool,
}

#[derive(Default)]
struct Module {
    /// A hook may add or replace class methods of the class that mixes
    /// the module in.
    hook: bool,
    /// Instance methods it defines by name.
    defines: HashSet<String>,
    /// It may define instance methods whose names the tree does not spell.
    opaque: bool,
    /// It defines an instance method named `class`.
    defines_class: bool,
    /// Modules it includes or prepends.
    mixins: Vec<Target>,
}

#[derive(Default)]
pub(super) struct Classes<'a> {
    /// Facts of each file, until `finish` has every file's namespaces.
    pending: Vec<(&'a File, Facts)>,
    /// Class symbol ID to its lexical path.
    paths: HashMap<&'a str, String>,
    /// Lexical path to the class declared there.
    groups: HashMap<String, Group<'a>>,
    /// Lexical path to the module declared there.
    modules: HashMap<String, Module>,
    /// Known lexical paths of classes and modules.
    namespaces: HashSet<String>,
    /// Names of classes and modules whose lexical path is unknown.
    unplaced: HashSet<String>,
    /// Names of classes and modules, at any path, that define an instance
    /// method named `class`.
    class_named: HashSet<String>,
    /// Method symbol IDs that define a class method.
    class_methods: HashSet<&'a str>,
    /// Instance method ID to the names it calls through `self.class`.
    calls: HashMap<&'a str, Vec<String>>,
    /// Lexical paths of classes whose every class method is unknown.
    unknown_paths: HashSet<String>,
    /// (lexical path, method name) of class methods that are unknown.
    unknown_path_methods: HashSet<(String, String)>,
    /// Class names, without their scope, whose every class method is
    /// unknown, where the change could not be placed at one path.
    unknown: HashSet<String>,
    /// (class name, method name) of unknown class methods, likewise.
    unknown_methods: HashSet<(String, String)>,
    /// Lexical paths whose ancestors may supply a constant.
    ancestored: HashSet<String>,
    /// Lexical paths, and names where the path is unknown, of namespaces
    /// given ancestors by a call outside their body.
    mixed_paths: HashSet<String>,
    mixed: HashSet<String>,
}

fn join(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_owned()
    } else {
        format!("{namespace}::{name}")
    }
}

fn leaf(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

// A path and its prefixes, innermost first: each names a namespace that exists.
fn chain(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut scope = path;
    while !scope.is_empty() {
        out.push(scope.to_owned());
        scope = scope.rsplit_once("::").map_or("", |(parent, _)| parent);
    }
    out
}

impl<'a> Classes<'a> {
    pub(super) fn collect(&mut self, file: &'a File) {
        self.pending.push((file, ruby_scopes::facts(&file.content)));
    }

    /// Places every class, module and change once all files are collected.
    pub(super) fn finish(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for (_, facts) in &pending {
            self.namespaces.extend(facts.namespaces.iter().cloned());
            for class in &facts.classes {
                if let (Some(path), true) = (&class.path, class.ancestored) {
                    self.ancestored.insert(path.clone());
                }
            }
            // Until each is placed, a namespace mixed from outside counts by name.
            for site in &facts.mixed {
                if let Site::Constant { spelling: s, .. } | Site::Name(s) = site {
                    self.mixed.insert(leaf(s).to_owned());
                }
            }
        }
        // A compact name such as `class Web::Client` inside `module Admin`
        // is looked up from `Admin` the way Ruby does.
        let placed: Vec<Vec<Option<String>>> = pending
            .iter()
            .map(|(_, facts)| {
                facts
                    .classes
                    .iter()
                    .map(|c| {
                        c.path
                            .clone()
                            .or_else(|| self.lookup(c.nesting.as_deref()?, &c.spelling))
                    })
                    .collect()
            })
            .collect();
        for ((_, facts), paths) in pending.iter().zip(&placed) {
            for (class, path) in facts.classes.iter().zip(paths) {
                match path {
                    Some(path) if class.path.is_none() => {
                        self.namespaces.extend(chain(path));
                        if class.ancestored {
                            self.ancestored.insert(path.clone());
                        }
                    }
                    Some(_) => {}
                    None => {
                        self.unplaced.insert(class.name.clone());
                    }
                }
                if class.defines_class {
                    self.class_named.insert(class.name.clone());
                }
            }
        }
        let site = |this: &Self, paths: &[Option<String>], facts: &Facts, site: &Site| match site {
            Site::Decl(start) => match facts.classes.iter().position(|c| c.start == *start) {
                Some(i) => paths[i]
                    .clone()
                    .ok_or_else(|| facts.classes[i].name.clone()),
                None => Err(String::new()),
            },
            Site::Constant { nesting, spelling } => this
                .lookup(nesting, spelling)
                .ok_or_else(|| leaf(spelling).to_owned()),
            Site::Name(name) => Err(name.clone()),
        };
        let mut mixed = HashSet::new();
        for ((_, facts), paths) in pending.iter().zip(&placed) {
            for s in &facts.mixed {
                match site(self, paths, facts, s) {
                    Ok(path) => {
                        self.mixed_paths.insert(path);
                    }
                    Err(name) => {
                        mixed.insert(name);
                    }
                }
            }
        }
        self.mixed = mixed;
        for ((file, facts), paths) in pending.iter().zip(&placed) {
            let mut at: HashMap<usize, Vec<&'a Symbol>> = HashMap::new();
            for s in &file.symbols {
                at.entry(s.source_start_byte).or_default().push(s);
            }
            let find = |start: &usize, kind: &str| {
                at.get(start)?
                    .iter()
                    .find(|s| s.kind == kind)
                    .map(|s| s.id.as_str())
            };
            for (class, path) in facts.classes.iter().zip(paths) {
                let Some(path) = path else {
                    continue;
                };
                // Constants in the body are looked up from the declaration
                // itself, then from where it is written; placed below, once
                // every class's superclass is known.
                // Inside a declaration whose own nesting is unknown, they are
                // not placed.
                let scopes = class.nesting.as_ref().map(|nesting| {
                    let mut scopes = vec![path.clone()];
                    scopes.extend(nesting.iter().cloned());
                    scopes
                });
                let target = |constant: &Option<String>| match (constant, &scopes) {
                    (Some(spelling), Some(scopes)) => {
                        Target::Written(scopes.clone(), spelling.clone())
                    }
                    (spelling, _) => {
                        Target::Unresolved(spelling.as_deref().map(|s| leaf(s).to_owned()))
                    }
                };
                if class.module {
                    let entry = self.modules.entry(path.clone()).or_default();
                    entry.hook |= class.hook;
                    entry.defines.extend(class.defines.iter().cloned());
                    entry.opaque |= class.opaque;
                    entry.defines_class |= class.defines_class;
                    entry
                        .mixins
                        .extend(class.mixins.iter().map(|m| target(&m.constant)));
                    continue;
                }
                let id = find(&class.start, "class");
                let mixins: Vec<_> = class
                    .mixins
                    .iter()
                    .map(|m| (id, m.at, m.kind, target(&m.constant)))
                    .collect();
                let group = self.groups.entry(path.clone()).or_default();
                match (&class.superclass, &class.nesting) {
                    (Some(s), Some(nesting)) => group.supers.push((nesting.clone(), s.clone())),
                    // Where it is written is unknown, so its superclass is too.
                    (Some(_), None) => {
                        self.unknown_paths.insert(path.clone());
                    }
                    (None, _) => {}
                }
                group.mixins.extend(mixins);
                group
                    .named
                    .extend(class.named.iter().map(|(at, name)| (id, *at, name.clone())));
                group.defines_class |= class.defines_class;
                if let Some(id) = id {
                    group.ids.push(id);
                    self.paths.insert(id, path.clone());
                }
            }
            for (s, method) in &facts.unknown {
                match (site(self, paths, facts, s), method.clone()) {
                    (Ok(path), Some(method)) => self.unknown_path_methods.insert((path, method)),
                    (Ok(path), None) => self.unknown_paths.insert(path),
                    (Err(name), Some(method)) => self.unknown_methods.insert((name, method)),
                    (Err(name), None) => self.unknown.insert(name),
                };
            }
            self.class_methods
                .extend(facts.class_methods.iter().filter_map(|m| find(m, "method")));
            for (method, name) in &facts.class_calls {
                if let Some(id) = find(method, "method") {
                    self.calls.entry(id).or_default().push(name.clone());
                }
            }
        }
        // Mixins were recorded with their constant only; place them now.
        let place = |path: &str, target: &Target| match target {
            Target::Written(scopes, spelling) => {
                self.body_lookup(path, scopes, spelling).map_or_else(
                    || Target::Unresolved(Some(leaf(spelling).to_owned())),
                    Target::Path,
                )
            }
            other => other.clone(),
        };
        let modules: Vec<(String, Vec<Target>)> = self
            .modules
            .iter()
            .map(|(path, m)| {
                (
                    path.clone(),
                    m.mixins.iter().map(|t| place(path, t)).collect(),
                )
            })
            .collect();
        let groups: Vec<(String, Vec<Target>)> = self
            .groups
            .iter()
            .map(|(path, g)| {
                (
                    path.clone(),
                    g.mixins.iter().map(|m| place(path, &m.3)).collect(),
                )
            })
            .collect();
        for (path, targets) in modules {
            if let Some(m) = self.modules.get_mut(&path) {
                m.mixins = targets;
            }
        }
        for (path, targets) in groups {
            if let Some(g) = self.groups.get_mut(&path) {
                for (m, target) in g.mixins.iter_mut().zip(targets) {
                    m.3 = target;
                }
            }
        }
    }

    /// Ruby's lookup of a constant written in the body of the class or
    /// module at `path`: the lexical scopes, then the ancestors of `path`
    /// that the repository has, then the top level. An ancestor from
    /// outside the repository is not assumed to declare it.
    fn body_lookup(&self, path: &str, scopes: &[String], spelling: &str) -> Option<String> {
        if self.unplaced.contains(leaf(spelling)) {
            return None;
        }
        if let Some(absolute) = spelling.strip_prefix("::") {
            return Some(absolute.to_owned());
        }
        let first = spelling.split("::").next()?;
        if let Some(found) = self.in_scopes(scopes, first, spelling) {
            return Some(found);
        }
        if self.mixed_paths.contains(path)
            || self.mixed.contains(leaf(path))
            || self.ancestor_declares(path, first, &mut HashSet::new())
        {
            return None;
        }
        Some(spelling.to_owned())
    }

    /// The constant in the first lexical scope that knows its first segment.
    fn in_scopes(&self, scopes: &[String], first: &str, spelling: &str) -> Option<String> {
        scopes
            .iter()
            .find(|scope| self.namespaces.contains(&join(scope, first)))
            .map(|scope| join(scope, spelling))
    }

    /// Whether a superclass or mixed-in module of `path` declares a
    /// constant named `first`. A mixin not yet placed is looked up in its
    /// lexical scopes only.
    fn ancestor_declares(&self, path: &str, first: &str, seen: &mut HashSet<String>) -> bool {
        if !seen.insert(path.to_owned()) {
            return false;
        }
        let declares = |ancestor: &str| self.namespaces.contains(&join(ancestor, first));
        let (mixins, supers): (Vec<&Target>, &[(Vec<String>, String)]) = match self.groups.get(path)
        {
            // A module prepended to the singleton class gives no constants.
            Some(g) => (
                g.mixins
                    .iter()
                    .filter(|m| m.2 != Mix::SingletonPrepend)
                    .map(|m| &m.3)
                    .collect(),
                &g.supers,
            ),
            None => (
                self.modules
                    .get(path)
                    .map_or_else(Vec::new, |m| m.mixins.iter().collect()),
                &[],
            ),
        };
        let mixed = mixins.into_iter().any(|target| match target {
            Target::Path(module) => declares(module),
            Target::Written(scopes, spelling) => {
                let spelling = spelling.trim_start_matches("::");
                let segment = spelling.split("::").next().unwrap_or_default();
                declares(
                    &self
                        .in_scopes(scopes, segment, spelling)
                        .unwrap_or_else(|| spelling.to_owned()),
                )
            }
            Target::Unresolved(_) => false,
        });
        mixed
            || supers.iter().any(|(outer, spelling)| {
                self.resolve(outer, spelling)
                    .is_some_and(|s| declares(s) || self.ancestor_declares(s, first, seen))
            })
    }

    /// Whether the class method `name` of the class at `path` may be defined,
    /// changed or hidden where the syntax tree cannot place it.
    fn uncertain(&self, path: &str, name: &str) -> bool {
        let leaf = leaf(path);
        self.unknown_paths.contains(path)
            || self
                .unknown_path_methods
                .contains(&(path.to_owned(), name.to_owned()))
            || self.unplaced.contains(leaf)
            || self.unknown.contains(leaf)
            || self
                .unknown_methods
                .contains(&(leaf.to_owned(), name.to_owned()))
    }

    /// Whether the namespace at `path` may have ancestors with constants.
    fn may_inherit_constants(&self, path: &str) -> bool {
        self.ancestored.contains(path)
            || self.mixed_paths.contains(path)
            || self.mixed.contains(leaf(path))
    }

    /// Ruby's lexical constant lookup: the first of the enclosing
    /// namespaces, innermost first, that knows the spelling's first
    /// segment. The top level comes after the innermost namespace's
    /// ancestors, so a namespace that may have ancestors leaves a top-level
    /// constant unknown. A constant no namespace knows is a top-level one
    /// from outside the repository. `None` when it may be any of several.
    fn lookup(&self, scopes: &[String], spelling: &str) -> Option<String> {
        if self.unplaced.contains(leaf(spelling)) {
            // That class may be the one named here.
            return None;
        }
        if let Some(absolute) = spelling.strip_prefix("::") {
            return Some(absolute.to_owned());
        }
        let first = spelling.split("::").next()?;
        for scope in scopes {
            if self.namespaces.contains(&join(scope, first)) {
                return Some(join(scope, spelling));
            }
        }
        if scopes
            .first()
            .is_some_and(|cref| self.may_inherit_constants(cref))
        {
            return None;
        }
        Some(spelling.to_owned())
    }

    /// The class a superclass constant written in `nesting` names.
    fn resolve(&self, nesting: &[String], spelling: &str) -> Option<&str> {
        let found = self.lookup(nesting, spelling)?;
        self.groups
            .get_key_value(&found)
            .map(|(path, _)| path.as_str())
    }

    /// The superclass every reopening that names one agrees on.
    fn superclass(&self, group: &Group<'_>) -> Option<&str> {
        let mut resolved = group
            .supers
            .iter()
            .map(|(outer, spelling)| self.resolve(outer, spelling));
        let first = resolved.next()??;
        resolved.all(|other| other == Some(first)).then_some(first)
    }

    /// Whether the class or module, or one of its ancestors, may define an
    /// instance method named `class`, which `self.class` would then call.
    /// One not found in the repository is not assumed to; one whose
    /// constant may name several is, when any of that name does.
    fn defines_class(&self, target: &Target, seen: &mut HashSet<String>) -> bool {
        let path = match target {
            Target::Path(path) => path,
            Target::Unresolved(name) => {
                return name
                    .as_ref()
                    .is_some_and(|n| self.class_named.contains(n) || self.unknown.contains(n))
            }
            Target::Written(..) => return true,
        };
        if !seen.insert(path.clone()) {
            return false;
        }
        // A file that does not parse may reopen it.
        if self.unknown.contains(leaf(path)) {
            return true;
        }
        if let Some(module) = self.modules.get(path) {
            return module.defines_class
                || module.mixins.iter().any(|m| self.defines_class(m, seen));
        }
        let Some(group) = self.groups.get(path) else {
            return false;
        };
        group.defines_class
            || group.mixins.iter().any(|(_, _, kind, m)| {
                matches!(kind, Mix::Include | Mix::Prepend) && self.defines_class(m, seen)
            })
            || group.supers.iter().any(|(outer, spelling)| {
                let target = match self.resolve(outer, spelling) {
                    Some(parent) => Target::Path(parent.to_owned()),
                    None => Target::Unresolved(Some(leaf(spelling).to_owned())),
                };
                self.defines_class(&target, seen)
            })
    }

    /// Whether the module, or one it includes, may define the instance
    /// method `name`.
    fn module_defines(&self, target: &Target, name: &str, seen: &mut HashSet<String>) -> bool {
        let Target::Path(path) = target else {
            return true;
        };
        if !seen.insert(path.clone()) {
            return false;
        }
        let Some(module) = self.modules.get(path) else {
            return true;
        };
        // Changed outside its body, or in a file that does not parse.
        if self.uncertain(path, name) {
            return true;
        }
        module.opaque
            || module.defines.contains(name)
            || module
                .mixins
                .iter()
                .any(|m| self.module_defines(m, name, seen))
    }

    /// The module a mixin names, when the repository has it.
    fn found(&self, target: &Target) -> Option<&Module> {
        match target {
            Target::Path(path) if !self.unknown.contains(leaf(path)) => self.modules.get(path),
            _ => None,
        }
    }

    /// Whether a mixin may give the class the class method `name`: a module
    /// not found in the repository, one with a hook, or an extended module,
    /// or one prepended to the singleton class, that defines the name.
    fn mixin_may_define(&self, kind: Mix, target: &Target, name: &str) -> bool {
        let Some(module) = self.found(target) else {
            return true;
        };
        module.hook
            || (matches!(kind, Mix::Extend | Mix::SingletonPrepend)
                && self.module_defines(target, name, &mut HashSet::new()))
    }

    /// Whether nothing in the class's body replaces the class method `name`
    /// after `def`, its winning definition in that class, or anywhere when
    /// the class has none: a call that names it, such as `class_attribute
    /// :limit`, or a mixin that may define it. Source order counts within
    /// one body; another reopening counts as later. A module found in the
    /// repository whose hook may change class methods, and a module
    /// prepended to the singleton class, count wherever they are mixed in:
    /// the hook may prepend to the singleton class too.
    fn settled(&self, group: &Group<'_>, name: &str, def: Option<&Symbol>) -> bool {
        let before = |id: Option<&str>, at: usize| {
            def.is_some_and(|d| id == Some(d.container_id.as_str()) && at < d.source_start_byte)
        };
        group
            .named
            .iter()
            .all(|(id, at, n)| n != name || before(*id, *at))
            && group.mixins.iter().all(|(id, at, kind, m)| {
                let hooked = self.found(m).is_some_and(|module| module.hook);
                let early = *kind != Mix::SingletonPrepend && before(*id, *at);
                !hooked && (early || !self.mixin_may_define(*kind, m, name))
            })
    }
}

impl Calls<'_> {
    pub(super) fn ruby_class_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        emit: &mut dyn FnMut(Relation),
    ) {
        let ruby = &idx.ruby;
        let Some(names) = ruby.calls.get(from.id.as_str()) else {
            return;
        };
        let Some(start) = ruby.paths.get(from.container_id.as_str()) else {
            return;
        };
        // An instance method named `class` makes `self.class` call it.
        if ruby.defines_class(&Target::Path(start.clone()), &mut HashSet::new()) {
            return;
        }
        for name in names {
            let mut path = start.as_str();
            for depth in 0..32 {
                let Some(group) = ruby.groups.get(path) else {
                    break;
                };
                if ruby.uncertain(path, name) {
                    break;
                }
                let found: Vec<&Symbol> = self
                    .global
                    .get(name.as_str())
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|s| {
                        group.ids.contains(&s.container_id.as_str())
                            && ruby.class_methods.contains(s.id.as_str())
                    })
                    .collect();
                if let Some(first) = found.first() {
                    // The last definition in one file wins. Across files the
                    // load order, and so the winner, is unknown.
                    if found.iter().all(|s| s.file_path == first.file_path) {
                        let to = found
                            .iter()
                            .max_by_key(|s| s.source_start_byte)
                            .unwrap_or(first);
                        if !ruby.settled(group, name, Some(to)) {
                            break;
                        }
                        let mut r = resolved_call(
                            from,
                            to,
                            if depth == 0 { 0.88 } else { 0.83 },
                            if depth == 0 {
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
                    break;
                }
                if !ruby.settled(group, name, None) {
                    break;
                }
                let Some(parent) = ruby.superclass(group) else {
                    break;
                };
                path = parent;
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
        let mut inv = Inventory {
            files,
            full: true,
            ..Default::default()
        };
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
    fn self_class_follows_a_qualified_superclass() {
        let api = "module Api\n  class Base\n    def self.timeout\n      30\n    end\n  end\nend\n";
        let other = "class Base\n  def self.timeout\n    1\n  end\nend\n";
        let client = "class Client < Api::Base\n  def fetch\n    self.class.timeout\n  end\nend\n";
        let edges = calls(&[("api.rb", api), ("other.rb", other), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:3"]);
    }

    #[test]
    fn self_class_looks_up_the_superclass_lexically() {
        let top = "class Base\n  def self.timeout\n    1\n  end\nend\n";
        let api = "module Api\n  class Base\n    def self.timeout\n      2\n    end\n  end\nend\n";
        let client = "module Api\n  class Client < Base\n    def fetch\n      self.class.timeout\n    end\n  end\nend\n";
        let edges = calls(&[("top.rb", top), ("api.rb", api), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:3"]);
        // `Api::Base` inside `module Outer` is `Outer::Api::Base` when that exists.
        let nested = "module Outer\n  module Api\n    class Base\n      def self.timeout\n        3\n      end\n    end\n  end\n  \
                      class Client < Api::Base\n    def fetch\n      self.class.timeout\n    end\n  end\nend\n";
        let edges = calls(&[("api.rb", api), ("nested.rb", nested)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:4"]);
        // `::Base` is the top-level class.
        let rooted = client.replace("< Base", "< ::Base");
        let edges = calls(&[("top.rb", top), ("api.rb", api), ("client.rb", &rooted)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:2"]);
    }

    #[test]
    fn self_class_sees_every_reopening_of_a_class() {
        let base = "class Base\n  def self.limit\n    1\n  end\nend\n";
        let client = "class Client < Base\n  def fetch\n    self.class.limit\n  end\nend\n";
        let more = "class Client\n  def self.limit\n    2\n  end\nend\n";
        let edges = calls(&[("base.rb", base), ("client.rb", client), ("more.rb", more)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Client.limit:2"]);
        // An extend in a reopening hides what the superclass would give.
        let extended = "class Client\n  extend Limits\nend\n";
        let edges = calls(&[
            ("base.rb", base),
            ("client.rb", client),
            ("ext.rb", extended),
        ]);
        assert!(targets(&edges, "Client.fetch").is_empty(), "{edges:?}");
        // Two definitions in different files leave the winner unknown.
        let again = "class Client\n  def self.limit\n    3\n  end\nend\n";
        let edges = calls(&[
            ("client.rb", client),
            ("more.rb", more),
            ("again.rb", again),
        ]);
        assert!(targets(&edges, "Client.fetch").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_broken_file_hides_the_classes_it_names() {
        let base = "class Base\n  def self.limit\n    1\n  end\nend\n";
        let client = "class Client < Base\n  def fetch\n    self.class.limit\n  end\nend\n";
        let broken = "class Client\n  def self.limit\n    2\n  end\n  def (\nend\n";
        let edges = calls(&[("base.rb", base), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.limit:2"]);
        let edges = calls_parsed(
            &[
                ("base.rb", base),
                ("client.rb", client),
                ("broken.rb", broken),
            ],
            false,
        );
        assert!(targets(&edges, "Client.fetch").is_empty(), "{edges:?}");
    }

    #[test]
    fn self_class_binds_in_a_parameter_default_and_through_a_top_level_superclass() {
        // A default value is evaluated with the instance as self.
        let code = "class Client\n  def self.limit\n    1\n  end\n  def fetch(n = self.class.limit)\n    n\n  end\nend\n";
        let edges = calls(&[("client.rb", code)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Client.limit:2"]);
        // A module without ancestors leaves the top-level class as the superclass.
        let top = "class Base\n  def self.timeout\n    1\n  end\nend\n";
        let client = "module Api\n  class Client < Base\n    def fetch\n      self.class.timeout\n    end\n  end\nend\n";
        let edges = calls(&[("top.rb", top), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:2"]);
        // `attr_accessor` in `class << self` hides only the names it defines.
        let config = "class Client\n  class << self\n    attr_accessor :config\n    def configure\n      1\n    end\n  end\n  \
                      def run\n    self.class.configure\n    self.class.config\n  end\nend\n";
        let edges = calls(&[("client.rb", config)]);
        assert_eq!(targets(&edges, "Client.run"), ["Client.configure:4"]);
        // Other calls on the class constant leave its class methods known.
        let used = "class Client < Base\n  def fetch\n    self.class.timeout\n  end\nend\nClient.new.fetch\nClient.timeout\n";
        let edges = calls(&[("top.rb", top), ("client.rb", used)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:2"]);
    }

    #[test]
    fn self_class_takes_the_last_definition_in_one_file() {
        let code =
            "class Client\n  def self.limit\n    1\n  end\n  def self.limit\n    2\n  end\n  \
                    def fetch\n    self.class.limit\n  end\nend\n";
        let edges = calls(&[("client.rb", code)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Client.limit:5"]);
    }

    #[test]
    fn self_class_without_a_class_method_emits_nothing() {
        let edges = calls(&[("client.rb", CLIENT)]);
        assert!(
            targets(&edges, "Client.fetch_missing").is_empty(),
            "{edges:?}"
        );
        for (name, code) in [
            // An instance method of the same name is not a class method.
            (
                "instance",
                "class Other\n  def limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            // A module method is not reachable from the including class.
            (
                "module",
                "module Limits\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            // In a class method, self.class is Class.
            (
                "class_method",
                "class Other\n  def self.limit\n    1\n  end\n  def self.run\n    self.class.limit\n  end\nend\n",
            ),
            // The method may come from the extended module instead.
            (
                "extended",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  extend Limits\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // An unknown superclass may define it.
            (
                "unknown_base",
                "class Other < External\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            // A module prepended to the singleton class runs first.
            (
                "prepended",
                "class Other\n  class << self\n    prepend Wrapper\n  end\n  def self.limit\n    1\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // An included module may add class methods through a hook.
            (
                "included",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  include Limits\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // A class-body call may define the class method.
            (
                "macro",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  scope :limit, -> { all }\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // A class inside a compact declaration has no known path, so it
            // may be the superclass.
            (
                "unplaced_base",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  class Web::Outer\n    class Base\n    end\n  end\n  \
                 class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            // The block's self is the receiver.
            (
                "instance_eval",
                "class Other\n  def self.limit\n    1\n  end\n  def run(x)\n    x.instance_eval { self.class.limit }\n  end\nend\n",
            ),
            // A definition outside the class body replaces the class method.
            (
                "outside_def",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  def run\n    self.class.limit\n  end\nend\n\
                 def Other.limit\n  2\nend\n",
            ),
            (
                "outside_singleton",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  def run\n    self.class.limit\n  end\nend\n\
                 class << Other\n  def limit\n    2\n  end\nend\n",
            ),
            (
                "outside_class_eval",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  def run\n    self.class.limit\n  end\nend\n\
                 Other.class_eval do\n  def self.limit\n    2\n  end\nend\n",
            ),
            // A call on the class constant can extend it like a bare one.
            (
                "constant_extend",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  Other.extend Limits\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // A parenthesized qualified receiver names the class too.
            (
                "qualified_receiver",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  class Other < ::Base\n    \
                 def (Api::Other).limit\n      2\n    end\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            // A private class method raises on an explicit receiver.
            (
                "private_class_method",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  def self.limit\n    2\n  end\n  \
                 private_class_method :limit\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "private_section",
                "class Other\n  class << self\n    private\n    def limit\n      2\n    end\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "private_def",
                "class Other\n  class << self\n    private def limit\n      2\n    end\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // A plain block in the class body keeps the class as self.
            (
                "block_extend",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  [1].each { extend Limits }\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "block_definition",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  [1].each do\n    \
                 def self.limit\n      2\n    end\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            // The superclass of the enclosing class may supply `Base` before
            // the top level does.
            (
                "ancestor_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Parent\n  class Base\n  end\nend\n\
                 module Api\n  class Outer < Parent\n    class Other < Base\n      def run\n        self.class.limit\n      \
                 end\n    end\n  end\nend\n",
            ),
            // `alias` and `undef` in `class << self` replace or remove it.
            (
                "singleton_alias",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  class << self\n    \
                 def other\n      2\n    end\n    alias limit other\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "singleton_undef",
                "class Other\n  def self.limit\n    1\n  end\n  class << self\n    undef limit\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // Ancestors given from outside the body, or under a condition.
            (
                "outside_include_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\nend\nApi.include Consts\n\
                 module Api\n  class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            (
                "conditional_include_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  include Consts if ENV[\"X\"]\n  \
                 class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            // A constant assigned in the namespace is found before the top level.
            (
                "assigned_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Web\n  Base = Class.new\n  \
                 class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            (
                "qualified_assigned_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Web\nend\nWeb::Base = Class.new\n\
                 module Web\n  class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            (
                "class_eval_include_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\nend\nApi.class_eval { include Consts }\n\
                 module Api\n  class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            // A block in `class << self` runs on the singleton class.
            (
                "singleton_block",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  class << self\n    \
                 [1].each { def limit; 2; end }\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "included_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  include Consts\n  \
                 class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
        ] {
            let edges = calls(&[("other.rb", code)]);
            assert!(
                !edges.iter().any(|(_, t, ..)| t.starts_with("Base.limit")
                    || t.starts_with("Other.limit")
                    || t.starts_with("Limits.limit")),
                "{name}: {edges:?}"
            );
        }
    }

    // `self.class.limit` in `Other.run`: whether it binds the class method.
    fn binds(code: &str) -> bool {
        let edges = calls(&[("other.rb", code)]);
        let found: Vec<_> = targets(&edges, "Other.run")
            .into_iter()
            .filter(|t| t.contains(".limit:"))
            .collect();
        assert!(found.len() <= 1, "{edges:?}");
        !found.is_empty()
    }

    #[test]
    fn an_instance_method_named_class_leaves_self_class_unknown() {
        let class = |body: &str| {
            format!(
                "class Other\n  def self.limit\n    1\n  end\n{body}\n  def run\n    self.class.limit\n  end\nend\n"
            )
        };
        for (name, code) in [
            ("def", class("  def class\n    Target\n  end")),
            ("define_method", class("  define_method(:class) { Target }")),
            ("alias", class("  alias class other")),
            ("alias_method", class("  alias_method :class, :other")),
            ("attr", class("  attr_reader :class")),
            (
                "reopening",
                class("") + "class Other\n  def class\n    Target\n  end\nend\n",
            ),
            (
                "superclass",
                "class Base\n  def class\n    Target\n  end\nend\n".to_owned()
                    + &class("").replace("class Other\n", "class Other < Base\n"),
            ),
            (
                "included",
                "module Kind\n  def class\n    Target\n  end\nend\n".to_owned()
                    + &class("")
                    + "class Other\n  include Kind\nend\n",
            ),
            (
                "included_before_def",
                "module Kind\n  def class\n    Target\n  end\nend\nclass Other\n  include Kind\n  def self.limit\n    1\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n"
                    .to_owned(),
            ),
            (
                "nested_include",
                "module Kind\n  alias_method :class, :other\nend\nmodule Wrap\n  include Kind\nend\nclass Base\n  prepend Wrap\nend\n\
                 class Other < Base\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n"
                    .to_owned(),
            ),
        ] {
            assert!(!binds(&code), "{name}: {code}");
        }
        // A superclass or module the repository does not have is not assumed
        // to redefine `class`, nor is a class method or another class.
        for (name, code) in [
            ("external_base", "class Other < External\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n"),
            ("external_include", "class Other\n  include External\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n"),
            ("class_method", "class Other\n  def self.class\n    1\n  end\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n"),
            ("other_class", "module Admin\n  class Other\n    def class\n      1\n    end\n  end\nend\nclass Other\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n"),
            ("plain_module", "module Kind\n  def other\n  end\nend\nclass Other\n  def self.limit\n    1\n  end\n  include Kind\n  def run\n    self.class.limit\n  end\nend\n"),
        ] {
            assert!(binds(code), "{name}: {code}");
        }
    }

    #[test]
    fn a_class_body_call_after_the_def_can_replace_it() {
        let class = |before: &str, after: &str| {
            format!(
                "class Other\n{before}\n  def self.limit\n    1\n  end\n{after}\n  def run\n    self.class.limit\n  end\nend\n"
            )
        };
        let hooked = "module Hooked\n  def self.included(base)\n    base.define_singleton_method(:limit) { 7 }\n  end\nend\n";
        let plain = "module Plain\n  def other\n  end\nend\n";
        let defines = "module Defines\n  def limit\n    3\n  end\nend\n";
        for call in [
            "  class_attribute :limit",
            "  cattr_accessor \"limit\"",
            "  define_singleton_method(:limit) { 2 }",
            "  class << self\n    delegate :limit, to: :config\n  end",
        ] {
            assert!(!binds(&class("", call)), "after: {call}");
            assert!(binds(&class(call, "")), "before: {call}");
            // A reopening counts as later, in this file or another.
            let reopened = class("", "") + "class Other\n" + call + "\nend\n";
            assert!(!binds(&reopened), "reopened: {call}");
            let edges = calls(&[
                ("other.rb", &class("", "")),
                ("more.rb", &format!("class Other\n{call}\nend\n")),
            ]);
            assert!(targets(&edges, "Other.run").is_empty(), "{call}: {edges:?}");
        }
        for (name, modules, call, kept) in [
            ("hooked_include", hooked, "  include Hooked", false),
            ("hooked_extend", hooked, "  extend Hooked", false),
            ("hooked_prepend", hooked, "  prepend Hooked", false),
            ("external_include", "", "  include External", false),
            ("external_extend", "", "  extend External", false),
            ("dynamic_include", "", "  include helpers", false),
            ("plain_include", plain, "  include Plain", true),
            ("plain_prepend", plain, "  prepend Plain", true),
            ("plain_extend", plain, "  extend Plain", true),
            ("defining_include", defines, "  include Defines", true),
            ("defining_extend", defines, "  extend Defines", false),
            (
                "singleton_include",
                defines,
                "  class << self\n    include Defines\n  end",
                false,
            ),
            (
                "macro",
                "",
                "  acts_as_list\n  scope :active, -> { all }",
                true,
            ),
        ] {
            let after = modules.to_owned() + &class("", call);
            assert_eq!(binds(&after), kept, "{name} after: {after}");
            // A hook found in the repository counts before the def too.
            let before = modules.to_owned() + &class(call, "");
            assert_eq!(
                binds(&before),
                !name.starts_with("hooked"),
                "{name} before: {before}"
            );
        }
        // Without a def of its own, a class whose mixin may define the
        // method hides the superclass's.
        let base = "class Base\n  def self.limit\n    1\n  end\nend\n";
        let sub = |body: &str| {
            format!(
                "{base}class Other < Base\n{body}\n  def run\n    self.class.limit\n  end\nend\n"
            )
        };
        assert!(binds(
            &(plain.to_owned() + &sub("  include Plain\n  extend Plain"))
        ));
        assert!(binds(&sub("  acts_as_list")));
        assert!(!binds(&(hooked.to_owned() + &sub("  include Hooked"))));
        assert!(!binds(&(defines.to_owned() + &sub("  extend Defines"))));
        assert!(!binds(&sub("  class_attribute :limit")));
    }

    #[test]
    fn a_hooked_module_counts_wherever_it_is_mixed_in() {
        let class = |before: &str, after: &str| {
            format!(
                "class Other\n{before}\n  def self.limit\n    1\n  end\n{after}\n  def run\n    self.class.limit\n  end\nend\n"
            )
        };
        let wrap = "module Wrap\n  def limit\n    2\n  end\nend\n";
        let other = "module Other2\n  def other\n  end\nend\n";
        for (name, module, kept) in [
            // The hook prepends to the singleton class, whose method wins.
            (
                "singleton_prepend",
                "module Hooked\n  def self.included(base)\n    base.singleton_class.prepend(Wrap)\n  end\nend\n",
                false,
            ),
            (
                "singleton_send",
                "module Hooked\n  def self.included(base)\n    base.singleton_class.send(:prepend, Wrap)\n  end\nend\n",
                false,
            ),
            (
                "class_methods",
                "module Hooked\n  extend Concern\n  class_methods do\n    def limit\n      3\n    end\n  end\nend\n",
                false,
            ),
            (
                "included_scope",
                "module Hooked\n  included do\n    scope :x\n  end\nend\n",
                false,
            ),
            (
                "empty_hook",
                "module Hooked\n  def self.included(base)\n  end\nend\n",
                true,
            ),
            (
                "unrelated_hook",
                "module Hooked\n  def self.included(base)\n    Log.info(\"mixed\")\n  end\nend\n",
                true,
            ),
            ("unhooked", "module Hooked\n  def other\n  end\nend\n", true),
        ] {
            let modules = format!("{wrap}{module}");
            for (place, code) in [
                ("before", modules.clone() + &class("  include Hooked", "")),
                ("after", modules.clone() + &class("", "  include Hooked")),
                (
                    "reopening",
                    modules.clone() + &class("", "") + "class Other\n  include Hooked\nend\n",
                ),
            ] {
                assert_eq!(binds(&code), kept, "{name} {place}: {code}");
            }
        }
        // A module not found in the repository counts only after the def.
        assert!(binds(&class("  include External", "")));
        assert!(!binds(&class("", "  include External")));
        // A module prepended to the singleton class wins wherever it is
        // written, for the names it defines, or for any name when it is not
        // found in the repository.
        for (name, body) in [
            ("call", "  singleton_class.prepend(PREPENDED)"),
            ("self_call", "  self.singleton_class.prepend PREPENDED"),
            ("singleton", "  class << self\n    prepend PREPENDED\n  end"),
        ] {
            for (module, kept) in [("Wrap", false), ("Other2", true), ("External", false)] {
                let body = body.replace("PREPENDED", module);
                for code in [class(&body, ""), class("", &body)] {
                    let code = format!("{wrap}{other}{code}");
                    assert_eq!(binds(&code), kept, "{name} {module}: {code}");
                }
            }
        }
        // A module that defines methods by computed names, and the
        // singleton class written with parentheses.
        for module in [
            "module Wrap\n  %i[limit].each { |m| define_method(m) { 2 } }\nend\n",
            "module Wrap\n  delegate :limit, to: :config\nend\n",
        ] {
            for body in [
                "  class << self\n    prepend Wrap\n  end",
                "  singleton_class().prepend(Wrap)",
            ] {
                let code = format!("{module}{}", class(body, ""));
                assert!(!binds(&code), "{code}");
            }
        }
        assert!(!binds(
            &(wrap.to_owned() + &class("  singleton_class().prepend(Wrap)", ""))
        ));
        // A module given methods from outside its body.
        for change in [
            "%i[limit].each { |m| Wrap.define_method(m) { 2 } }\n",
            "Wrap.attr_reader(*NAMES)\n",
            "Wrap.module_eval { }\n",
            "Wrap.define_method(:limit) { 2 }\n",
        ] {
            let code = format!(
                "module Wrap\nend\n{change}{}",
                class("  singleton_class.prepend(Wrap)", "")
            );
            assert!(!binds(&code), "{code}");
        }
        assert!(binds(&format!(
            "module Wrap\nend\nWrap.define_method(:other) {{ 2 }}\n{}",
            class("  singleton_class.prepend(Wrap)", "")
        )));
        // A hook that passes an anonymous parameter on.
        for hook in [
            "def self.included(*)\n    Setup.call(*)\n  end",
            "def self.included(...)\n    Setup.call(...)\n  end",
        ] {
            let code = format!(
                "module Hooked\n  {hook}\nend\n{}",
                class("  include Hooked", "")
            );
            assert!(!binds(&code), "{code}");
        }
        // A module it includes defines the name too.
        let nested = format!("module Outer\n  include Wrap\nend\n{wrap}");
        assert!(!binds(
            &(nested + &class("  singleton_class.prepend(Outer)", ""))
        ));
    }

    // Whether the related classes keep their edges: `Api::Client.run` to
    // `Api::Client.limit`, and `Api::Client.wait` to `Base.timeout`.
    fn related(other: &str) -> (bool, bool) {
        let api = "class Base\n  def self.timeout\n    1\n  end\nend\nmodule Api\n  class Client < Base\n    \
                   def self.limit\n      2\n    end\n    def run\n      self.class.limit\n    end\n    \
                   def wait\n      self.class.timeout\n    end\n  end\nend\n";
        let edges = calls_parsed(&[("api.rb", api), ("other.rb", other)], false);
        let run = targets(&edges, "Client.run");
        let wait = targets(&edges, "Client.wait");
        assert!(run.iter().all(|t| t == "Client.limit:8"), "{edges:?}");
        assert!(wait.iter().all(|t| t == "Base.timeout:2"), "{edges:?}");
        (!run.is_empty(), !wait.is_empty())
    }

    // Changes to the class methods of a class: `q` is its constant as
    // written at the top level, `x` its name in namespace `ns`.
    fn changes(ns: &str, x: &str, q: &str) -> Vec<(&'static str, String)> {
        let wrap = |body: String| {
            if ns.is_empty() {
                body + "\n"
            } else {
                format!("module {ns}\n{body}\nend\n")
            }
        };
        let reopen = |body: &str| wrap(format!("class {x}\n{body}\nend"));
        vec![
            ("extend", format!("{q}.extend Limits\n")),
            ("include", format!("{q}.include Limits\n")),
            ("send", format!("{q}.send(:define_singleton_method, :limit) {{ 3 }}\n")),
            ("class_eval", format!("{q}.class_eval {{ }}\n")),
            ("singleton_class", format!("class << {q}\n  def limit; end\nend\n")),
            ("body_extend", reopen("  extend Limits")),
            ("block_def", reopen("  [1].each do\n    def self.limit; end\n    def self.timeout; end\n  end")),
            ("singleton_block", reopen("  class << self\n    [1].each { }\n  end")),
            ("alias", reopen("  class << self\n    alias limit other\n    alias timeout other\n  end")),
            ("private_class_method", reopen("  def self.limit; end\n  def self.timeout; end\n  private_class_method :limit, :timeout")),
            ("private_section", reopen("  class << self\n    private\n    def limit; end\n    def timeout; end\n  end")),
            ("attr_accessor", reopen("  class << self\n    attr_accessor :limit, :timeout\n  end")),
            ("relative_def", wrap(format!("def {x}.limit; end\ndef {x}.timeout; end"))),
            ("relative_extend", wrap(format!("{x}.extend Limits"))),
            ("broken", reopen("  def (")),
        ]
    }

    #[test]
    fn a_change_to_another_class_of_the_same_name_keeps_the_edge() {
        let mut kept = Vec::new();
        for x in ["Client", "Base"] {
            let unrelated = format!("module Admin\n  class {x}\n  end\nend\n");
            let mut variants = changes("Admin", x, &format!("Admin::{x}"));
            variants.push((
                "compact",
                format!("module Admin\n  class Web::{x}\n    extend Limits\n    def self.limit; end\n  end\nend\n"),
            ));
            for (name, change) in variants {
                let (run, wait) = related(&(unrelated.clone() + &change));
                kept.push((x, name, if x == "Client" { run } else { wait }));
                // The edge of the class not named stays too.
                if name != "broken" {
                    assert!(run && wait, "{x} {name}: {change}");
                }
            }
        }
        // A file that does not parse names its classes only by name.
        let lost: Vec<_> = kept
            .iter()
            .filter(|(.., k)| !k)
            .map(|(x, name, _)| format!("{x} {name}"))
            .collect();
        assert_eq!(lost, ["Client broken", "Base broken"]);
        assert_eq!(kept.len(), 32);
    }

    #[test]
    fn a_change_to_the_class_itself_leaves_no_edge() {
        let mut variants: Vec<(&str, String, bool)> = changes("Api", "Client", "Api::Client")
            .into_iter()
            .map(|(name, change)| (name, change, true))
            .collect();
        variants.extend(
            changes("", "Base", "Base")
                .into_iter()
                .map(|(name, change)| (name, change, false)),
        );
        variants.push((
            "compact",
            "module Admin\n  class Api::Client\n    extend Limits\n  end\nend\n".to_owned(),
            true,
        ));
        variants.push((
            "inside_module",
            "module Api\n  Client.extend Limits\nend\n".to_owned(),
            true,
        ));
        for (name, change, client) in variants {
            let (run, wait) = related(&change);
            if client {
                assert!(!run, "Client {name}: {change}");
            } else {
                // A superclass reopened in a file that does not parse may
                // also define an instance method named `class` there.
                assert!(run != (name == "broken") && !wait, "Base {name}: {change}");
            }
        }
    }

    #[test]
    fn findings_of_the_cold_check() {
        // `class Api::Outer` does not open `Api`, so `Base` is the top-level class.
        let compact = "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  class Base\n    def self.limit\n      2\n    end\n  end\nend\n\
                       class Api::Outer\n  class Client < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n";
        let edges = calls(&[("a.rb", compact)]);
        assert_eq!(targets(&edges, "Client.run"), ["Base.limit:2"]);
        // A change written there to `Client` is to the top-level class.
        let top = "class Base\n  def self.limit\n    1\n  end\nend\nclass Client < Base\n  def run\n    self.class.limit\n  end\nend\n";
        let change = "module Api\n  class Client\n  end\nend\nclass Api::Outer\n  def Client.limit\n    2\n  end\nend\n";
        let edges = calls(&[("a.rb", top), ("b.rb", change)]);
        assert!(targets(&edges, "Client.run").is_empty(), "{edges:?}");
        // A call on the class constant that names the method.
        let class = "class Other\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n";
        assert!(binds(class));
        assert!(!binds(
            &(class.to_owned() + "Other.class_attribute :limit\n")
        ));
        let inside = class.replace("  def run", "  Other.class_attribute :limit\n  def run");
        assert!(!binds(&inside));
        // `def class` in a block of the class body still defines it on the class.
        for block in [
            "  [1].each { def class; Target; end }",
            "  [1].each { define_method(:class) { Target } }",
        ] {
            let code = class.replace("  def run", &format!("{block}\n  def run"));
            assert!(!binds(&code), "{block}");
        }
        // A module or superclass reopened in a file that does not parse.
        let base = "class Base\n  def self.limit\n    1\n  end\nend\n";
        let plain = "module Plain\n  def other\n  end\nend\n";
        let sub = format!("{base}{plain}class Other < Base\n  include Plain\n  def run\n    self.class.limit\n  end\nend\n");
        assert!(binds(&sub));
        let broken = "module Plain\n  def self.included(b); end\n  def (\nend\n";
        let edges = calls_parsed(&[("other.rb", &sub), ("broken.rb", broken)], false);
        assert!(targets(&edges, "Other.run").is_empty(), "{edges:?}");
    }

    #[test]
    fn self_class_prefers_the_nearest_class_method_and_skips_instance_methods() {
        let code = "class Base\n  def self.limit\n    1\n  end\nend\n\
                    class Client < Base\n  def limit\n    2\n  end\n  def run\n    self.class.limit\n  end\nend\n\
                    class Tight < Base\n  class << self\n    def limit\n      3\n    end\n  end\n  def run\n    self.class.limit\n  end\nend\n";
        let edges = calls(&[("client.rb", code)]);
        assert_eq!(targets(&edges, "Client.run"), ["Base.limit:2"]);
        assert_eq!(targets(&edges, "Tight.run"), ["Tight.limit:16"]);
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
