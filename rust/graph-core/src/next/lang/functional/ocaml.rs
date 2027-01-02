//! OCaml distinguishes the head of an application from a callable argument.
//! A local let binding shadows candidates introduced by an open declaration.
//! Every name of a qualifier decides the target, through the modules of the
//! file and of other files, their aliases and functor applications. An
//! `open` or `include` brings a module's bindings into scope.
use super::*;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) struct Scope<'a> {
    source: &'a str,
    /// The modules opened anywhere, by text, for a file whose tree has an
    /// error.
    opens: Vec<&'a str>,
    methods: BTreeMap<usize, usize>,
    /// The file's module symbols by their span, and their spans by ID.
    modules: HashMap<(usize, usize), &'a Symbol>,
    spans: HashMap<&'a str, Vec<(usize, usize)>>,
    /// The modules of every OCaml file.
    files: &'a Files<'a>,
    /// The file among the sources [`Files`] reads, so its tree is
    /// read once for the run. None when the scanned text is not the file's
    /// own, so no module of the file is known.
    file: Option<usize>,
    /// Whether the module paths of the file's items are resolved: each in
    /// source order, so it finds the earlier ones resolved.
    warmed: std::cell::Cell<bool>,
    /// The `include` items being followed, each with the name looked up
    /// through it: one reached again is a cycle.
    following: std::cell::RefCell<HashSet<(usize, usize, String)>>,
}

// A cycle of module paths is ended by [`Files::pending`], a long chain by
// NESTING.
use crate::syntax::ocaml_modules::{Body, Exports, Kind, LocalOpen, Modules, Open, NESTING};

/// A module path looked up from a place in a file: the file, the place,
/// the path and whether it names a functor.
type PathKey = (usize, usize, String, bool);

/// The module symbols of every OCaml file, so a path into another file's
/// module is matched name by name, and what each implementation's tree
/// says, read once for the run.
pub(super) struct Files<'a> {
    /// Each module symbol's name, container, file and start by its ID.
    modules: HashMap<&'a str, (&'a str, &'a str, &'a str, usize)>,
    /// The IDs of the module symbols of each name.
    named: HashMap<&'a str, Vec<&'a str>>,
    /// The module name of each OCaml file, in lower case.
    roots: HashSet<String>,
    /// The OCaml symbols other than modules that hold members, such as
    /// classes: what they hold is no module's member.
    owners: HashSet<&'a str>,
    /// Type lookup also sees interface-local declarations. Only
    /// implementations supply includes for other compilation units.
    sources: Vec<&'a File>,
    for_types: bool,
    /// All sources by path and by module name in lower case.
    by_path: HashMap<&'a str, usize>,
    by_root: HashMap<String, Vec<usize>>,
    /// Each implementation's tree once read.
    trees: Vec<std::cell::OnceCell<Option<Modules>>>,
    /// Each module path looked up from an item, resolved once for the run:
    /// an `open` or `include` item, a local open, an alias or a functor
    /// application. A call's qualifier is not kept: no lookup asks again.
    paths: std::cell::RefCell<HashMap<PathKey, Lookup<View>>>,
    /// The lookups under way: one that reaches itself cannot tell.
    pending: std::cell::RefCell<HashSet<PathKey>>,
    nesting: std::cell::Cell<usize>,
}

pub(super) fn files(files: &[File]) -> Files<'_> {
    index_files(files, false)
}

fn index_files(files: &[File], for_types: bool) -> Files<'_> {
    let ocaml = files.iter().filter(|f| f.language == "OCaml");
    let sources: Vec<_> = ocaml
        .clone()
        .filter(|f| f.path.ends_with(".ml") || for_types && f.path.ends_with(".mli"))
        .collect();
    let mut by_root: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, file) in sources.iter().enumerate() {
        by_root
            .entry(root(&file.path).to_ascii_lowercase())
            .or_default()
            .push(i);
    }
    let mut out = Files {
        modules: HashMap::new(),
        named: HashMap::new(),
        owners: HashSet::new(),
        by_path: (sources.iter().enumerate())
            .map(|(i, file)| (file.path.as_str(), i))
            .collect(),
        by_root,
        trees: sources.iter().map(|_| Default::default()).collect(),
        sources,
        for_types,
        paths: Default::default(),
        pending: Default::default(),
        nesting: Default::default(),
        roots: ocaml
            .clone()
            .map(|f| root(&f.path).to_ascii_lowercase())
            .collect(),
    };
    let symbols = ocaml.flat_map(|f| &f.symbols);
    let others: HashSet<&str> = (symbols.clone())
        .filter(|s| s.kind != "module")
        .map(|s| s.id.as_str())
        .collect();
    out.owners = (symbols.clone())
        .map(|s| s.container_id.as_str())
        .filter(|c| others.contains(c))
        .collect();
    for s in symbols.filter(|s| s.kind == "module") {
        let entry = (
            s.name.as_str(),
            s.container_id.as_str(),
            s.file_path.as_str(),
            s.source_start_byte,
        );
        out.modules.insert(s.id.as_str(), entry);
        out.named
            .entry(s.name.as_str())
            .or_default()
            .push(s.id.as_str());
    }
    out
}

pub(super) type QualifiedTypes<'a> = HashMap<&'a str, HashMap<usize, &'a Symbol>>;

pub(super) fn qualified_types<'a>(inv: &'a Inventory, all: &ByName<'a>) -> QualifiedTypes<'a> {
    let modules = std::cell::OnceCell::new();
    let mut targets = QualifiedTypes::new();
    for file in inv.files.iter().filter(|f| {
        f.language == "OCaml"
            && f.symbols
                .iter()
                .any(|s| matches!(s.kind.as_str(), "function" | "method"))
    }) {
        let Some(sites) = crate::syntax::ocaml_modules::type_sites(file) else {
            continue;
        };
        let scope = std::cell::OnceCell::new();
        for (name, at) in sites.values().flat_map(|types| types.keys()) {
            let (Some(at), Some((path, leaf))) = (at, name.rsplit_once('.')) else {
                continue;
            };
            let Some(candidates) = all.get(leaf) else {
                continue;
            };
            let files = modules.get_or_init(|| index_files(&inv.files, true));
            let Some(&index) = files.by_path.get(file.path.as_str()) else {
                continue;
            };
            let scope = scope.get_or_init(|| Scope::type_scope(files, index));
            let Lookup::Found(view) = scope.resolve(*at, path, false) else {
                continue;
            };
            let Lookup::Found(mut found) =
                scope.follow(leaf, &view, |v| scope.member_step(v, candidates, true))
            else {
                continue;
            };
            if found.iter().any(|to| to.file_path.ends_with(".ml")) {
                found.retain(|to| !to.file_path.ends_with(".mli"));
            }
            if let [to] = found.as_slice() {
                targets.entry(&file.path).or_default().insert(*at, *to);
            }
        }
    }
    targets
}

/// The module name a file defines, `geo` for `lib/geo.ml`.
fn root(path: &str) -> &str {
    stem(path).rsplit('/').next().unwrap_or_default()
}

impl Files<'_> {
    // Enter the actual declaration even across files. A path of names alone
    // would lose signature constraints, aliases and recursive group ownership.
    fn type_child(&self, module: &str, name: &str) -> Lookup<(usize, View)> {
        let mut selected: Option<(usize, usize)> = None;
        for &file in self
            .by_root
            .get(&module.to_ascii_lowercase())
            .into_iter()
            .flatten()
        {
            let Some(index) = self.tree(file).and_then(|tree| tree.child(None, name)) else {
                continue;
            };
            if let Some((previous, _)) = selected {
                let path = &self.sources[file].path;
                if stem(path) != stem(&self.sources[previous].path) {
                    return Lookup::Unknown;
                }
                if path.ends_with(".mli") {
                    continue;
                }
            }
            selected = Some((file, index));
        }
        if let Some((file, i)) = selected {
            if let Some(tree) = self.tree(file) {
                return Lookup::Found((tree.declared[i].range.start, View::Local(file, i)));
            }
        }
        Lookup::No
    }

    /// Reuse the signature parse for interfaces and declaration projections
    /// for clean implementations. Recover missing views on first lookup.
    fn tree(&self, file: usize) -> Option<&Modules> {
        let source = self.sources.get(file)?;
        if source.path.ends_with(".mli") {
            return crate::syntax::ocaml_modules::interface_modules(source);
        }
        if let Some(view) = crate::syntax::ocaml_modules::implementation(source) {
            return Some(if self.for_types {
                &view.types
            } else {
                &view.values
            });
        }
        let tree = self.trees.get(file)?.get_or_init(|| {
            #[cfg(test)]
            READS.with(|r| r.set(r.get() + 1));
            crate::syntax::ocaml_modules::read(&source.content, self.for_types)
        });
        tree.as_ref()
    }

    /// Values from an inline open share the enclosing module's container
    /// for lexical lookup but are absent from its exports.
    fn is_opened_value(&self, binding: &Symbol) -> bool {
        self.by_path
            .get(binding.file_path.as_str())
            .and_then(|&file| self.tree(file))
            .and_then(|tree| tree.opened_until(binding.source_start_byte))
            .is_some()
    }

    /// The names of the modules from the file down to a container,
    /// outermost first. None when they nest deeper than NESTING.
    fn chain(&self, container: &str) -> Option<Vec<&str>> {
        let mut out = Vec::new();
        let mut at = container;
        while let Some(&(name, outer, _, _)) = self.modules.get(at) {
            if out.len() == NESTING {
                return None;
            }
            out.push(name);
            at = outer;
        }
        out.reverse();
        Some(out)
    }

    /// Where a file of that module name declares a module at the path,
    /// its latest declaration.
    fn declares(&self, module: &str, path: &[String]) -> Option<usize> {
        let ids = path.last().and_then(|last| self.named.get(last.as_str()))?;
        ids.iter()
            .filter_map(|&id| {
                let &(_, _, file, start) = self.modules.get(id)?;
                let chain = self.chain(id);
                (module.eq_ignore_ascii_case(root(file)) && chain.is_some_and(|c| c == path))
                    .then_some(start)
            })
            .max()
    }

    /// Each implementation of that module name with each
    /// `include` item of the module at a path, read from its tree, whatever
    /// they include: a binding after all of them is the module's own.
    /// Unknown when one of them declares it as something other than a
    /// structure or a functor, such as an alias or a functor application.
    /// A file whose tree has an error, or that lacks the module, tells
    /// nothing.
    fn includes(&self, module: &str, path: &[String]) -> Lookup<Vec<Include<'_>>> {
        let mut out = Vec::new();
        let files = self.by_root.get(&module.to_ascii_lowercase());
        'files: for &file in files.into_iter().flatten() {
            if self.sources[file].path.ends_with(".mli") {
                continue;
            }
            let Some(tree) = self.tree(file) else {
                continue;
            };
            let mut owner = None;
            for name in path {
                let found = tree.child(owner, name).map(|i| &tree.declared[i]);
                match found {
                    None => continue 'files,
                    Some(m) if matches!(m.body, Body::Structure | Body::Functor) => {
                        owner = Some(m.scope.start)
                    }
                    Some(_) => return Lookup::Unknown,
                }
            }
            out.extend(tree.includes_of(owner).map(|o| (file, o)));
        }
        Lookup::Found(out)
    }
}

/// A module a qualified name reaches.
#[derive(Clone)]
enum View {
    /// A declared module, by file and index in [`Modules::declared`]. Once
    /// followed through aliases and applications ([`Scope::view`]), a
    /// `struct ... end` module or the structure of a functor reached
    /// through its application.
    Local(usize, usize),
    /// The module at a path inside another file's module, the file itself
    /// for an empty path.
    File(String, Vec<String>),
    /// A resolved module with the signatures along its alias path.
    Restricted(Box<View>, Vec<Arc<Exports>>),
}

impl View {
    fn restrict(self, limits: &[Arc<Exports>]) -> Option<Self> {
        if limits.is_empty() {
            return Some(self);
        }
        let (inner, mut all) = match self {
            Self::Restricted(inner, all) => (inner, all),
            other => (Box::new(other), Vec::new()),
        };
        if all.len() + limits.len() > NESTING {
            return None;
        }
        all.extend_from_slice(limits);
        Some(Self::Restricted(inner, all))
    }
}

/// What a name looked up in a module, or in scope, leads to.
#[derive(Clone)]
enum Lookup<T> {
    Found(T),
    /// The module cannot provide the name.
    No,
    /// The engine cannot tell whether, or what, the module provides.
    Unknown,
}

// An include and its declaring file, even when reached from another file.
type Include<'a> = (usize, &'a Open);

/// A binding or the includes after it, in source order.
enum Step<'a, T> {
    Done(Lookup<T>),
    Includes(Vec<Include<'a>>, Lookup<T>),
}

impl Exports {
    fn missing<T>(&self) -> Lookup<T> {
        if self.incomplete {
            Lookup::Unknown
        } else {
            Lookup::No
        }
    }
}

impl<T> Step<'_, T> {
    // Missing implementation evidence for an explicit export cannot
    // justify falling back to an earlier include of the same name.
    fn required(self) -> Self {
        match self {
            Self::Done(Lookup::No) => Self::Done(Lookup::Unknown),
            Self::Includes(items, Lookup::No) => Self::Includes(items, Lookup::Unknown),
            other => other,
        }
    }
}

pub(super) fn scope<'a>(
    path: &str,
    source: &'a str,
    symbols: &'a [Symbol],
    files: &'a Files<'a>,
) -> Scope<'a> {
    let mut modules = HashMap::new();
    for s in symbols.iter().filter(|s| s.kind == "module") {
        modules
            .entry((s.source_start_byte, s.source_end_byte))
            .or_insert(s);
    }
    let mut spans: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    for (&span, m) in &modules {
        spans.entry(m.id.as_str()).or_default().push(span);
    }
    let file = (files.by_path.get(path).copied())
        .filter(|&i| files.sources[i].content == source.as_bytes());
    Scope {
        modules,
        spans,
        files,
        file,
        warmed: Default::default(),
        following: Default::default(),
        source,
        opens: re!(r"(?m)^\s*open!?\s+([A-Z][\w']*)")
            .captures_iter(source)
            .filter_map(|c| Some(c.get(1)?.as_str()))
            .collect(),
        methods: symbols
            .iter()
            .filter(|s| s.kind == "method")
            .map(|s| (s.source_start_byte, s.source_end_byte))
            .collect(),
    }
}

impl Scope<'_> {
    // A method is scanned separately, even when it shares its owner's line.
    fn own_body<'a>(&self, from: &Symbol, block: &'a str) -> std::borrow::Cow<'a, str> {
        let start = from.source_start_byte;
        let mut body = std::borrow::Cow::Borrowed(block);
        for (&a, &b) in self.methods.range(start..start + block.len()) {
            if a > start && b > a && b <= start + block.len() {
                body.to_mut()
                    .replace_range(a - start..b - start, &" ".repeat(b - a));
            }
        }
        body
    }

    /// Whether a value binding is a member of a module of the file that
    /// encloses code at `at`.
    fn in_enclosing(&self, binding: &Symbol, at: usize) -> bool {
        binding.kind == "method"
            && (self
                .spans
                .get(binding.container_id.as_str())
                .into_iter()
                .flatten())
            .any(|&(start, end)| start <= at && at < end)
    }

    fn visible_at(&self, binding: &Symbol, at: usize) -> bool {
        if let Some((group, recursive)) = self
            .tree()
            .and_then(|tree| tree.binding_groups.get(&binding.source_start_byte))
        {
            if group.contains(&at) {
                return *recursive;
            }
        }
        if binding.source_end_byte <= at {
            return binding.kind == "function" || self.in_enclosing(binding, at);
        }
        // Only a recursive declaration is visible inside its initializer.
        // A module let is indexed as a method, but still binds its own name.
        binding.source_start_byte <= at
            && matches!(binding.kind.as_str(), "function" | "method")
            && self
                .source
                .get(binding.source_start_byte..binding.source_end_byte)
                .is_some_and(|s| re!(r"(?s)^\s*let\b(?:\s|\(\*.*?\*\))*rec\b").is_match(s))
    }
}

impl<'a> Scope<'a> {
    // Type lookup needs the lexical tree and declaration owners only.
    // Resolve paths on demand, even when entering a different file.
    fn type_scope(files: &'a Files<'a>, file: usize) -> Self {
        Self {
            files,
            file: Some(file),
            warmed: std::cell::Cell::new(files.nesting.get() != 0),
            following: Default::default(),
            source: "",
            opens: Vec::new(),
            methods: BTreeMap::new(),
            modules: HashMap::new(),
            spans: HashMap::new(),
        }
    }

    fn tree(&self) -> Option<&'a Modules> {
        self.files.tree(self.file?)
    }

    /// The module a dotted path names from code at `at`, followed through
    /// aliases, and through applications to a functor's structure. Each
    /// path is resolved once for the run from each place.
    fn path(&self, at: usize, path: &str, functor: bool) -> Lookup<View> {
        let Some(file) = self.file else {
            return Lookup::Unknown;
        };
        self.path_in(file, at, path, functor)
    }

    fn path_in(&self, file: usize, at: usize, path: &str, functor: bool) -> Lookup<View> {
        if self.file == Some(file) && !self.warmed.replace(true) {
            self.warm();
        }
        let key = (file, at, path.to_owned(), functor);
        if let Some(found) = self.files.paths.borrow().get(&key) {
            return found.clone();
        }
        let nesting = self.files.nesting.get();
        if nesting >= NESTING || !self.files.pending.borrow_mut().insert(key.clone()) {
            return Lookup::Unknown;
        }

        #[cfg(test)]
        RESOLVED.with(|r| r.borrow_mut().push((at, path.to_owned())));
        self.files.nesting.set(nesting + 1);
        // Includes bind names in their declaring file. Resolve just this
        // path under the shared cycle and nesting guards, without warming
        // unrelated items or constructing the file's callable index.
        let found = if self.file == Some(file) {
            self.resolve(at, path, functor)
        } else {
            Self::type_scope(self.files, file).resolve(at, path, functor)
        };
        self.files.nesting.set(nesting);
        self.files.pending.borrow_mut().remove(&key);
        self.files.paths.borrow_mut().insert(key, found.clone());
        found
    }

    /// The module a call's qualifier names at `site`, resolved without
    /// being kept, as no other lookup asks for that place.
    fn qualifier(&self, site: usize, path: &str) -> Lookup<View> {
        if self.file.is_none() {
            return Lookup::Unknown;
        }
        if !self.warmed.replace(true) {
            self.warm();
        }
        self.resolve(site, path, false)
    }

    /// Resolves the path of each `open`, `include`, local open, alias and
    /// functor application of the file in source order. A path depends
    /// only on the items before it, so each lookup then finds those
    /// resolved and nests no deeper than one item.
    fn warm(&self) {
        let Some(tree) = self.tree() else {
            return;
        };
        let mut items = Vec::new();
        for o in &tree.opens {
            items.extend(o.path.as_deref().map(|p| (o.range.start, p, o.applied)));
        }
        for o in &tree.local_opens {
            items.extend(o.path.as_deref().map(|p| (o.start, p, false)));
        }
        for m in &tree.declared {
            match &m.body {
                Body::Alias(p) => items.push((m.range.start, p, false)),
                Body::Application(p) => items.push((m.range.start, p, true)),
                _ => {}
            }
        }
        items.sort_by_key(|&(at, _, _)| at);
        for (at, path, functor) in items {
            self.path(at, path, functor);
        }
    }

    /// The first name is looked up in scope ([`Self::bound`]); a name no
    /// item of the file binds is another file's module. No when the path
    /// leads out of the repository.
    fn resolve(&self, at: usize, path: &str, functor: bool) -> Lookup<View> {
        let mut segments = path
            .split('.')
            .map(|name| match name.strip_suffix("()") {
                Some(name) if self.files.for_types => (name, true),
                _ => (name, false),
            })
            .peekable();
        let (first, mut applied) = segments.next().unwrap_or_default();
        let mut module = match self.bound(at, first) {
            Lookup::Found(module) => module,
            Lookup::No => View::File(first.to_owned(), Vec::new()),
            Lookup::Unknown => return Lookup::Unknown,
        };
        loop {
            let last = segments.peek().is_none();
            let Some(view) = self.view(module, applied || functor && last) else {
                return Lookup::Unknown;
            };
            let Some((segment, call)) = segments.next() else {
                return Lookup::Found(view);
            };
            applied = call;
            module = match self.child(&view, segment) {
                Lookup::Found(module) => module,
                other => return other,
            };
        }
    }

    /// The module whose members a module of the file exposes: itself for a
    /// structure, the target of an alias, the functor of an application.
    /// A functor itself is seen into only through an application.
    fn view(&self, module: View, functor: bool) -> Option<View> {
        let View::Local(file, i) = module else {
            return Some(module);
        };
        let m = self.files.tree(file)?.declared.get(i)?;
        let target =
            |path: &str, functor: bool| match self.path_in(file, m.range.start, path, functor) {
                Lookup::Found(v) => Some(v),
                _ => None,
            };
        let resolved = match &m.body {
            Body::Structure => Some(module),
            Body::Functor if functor => Some(module),
            Body::Alias(path) => target(path, functor),
            // Another file's functor is seen as its module path.
            Body::Application(path) => target(path, true),
            _ => None,
        }?;
        resolved.restrict(&m.limits)
    }

    /// A declaration hides all earlier includes. Calls still follow only
    /// a single local include with no competing declaration.
    fn provided<T>(
        &self,
        view: &View,
        includes: impl Iterator<Item = Include<'a>>,
        own: Option<(usize, T)>,
    ) -> Step<'a, T> {
        let later: Vec<_> = includes
            .filter(|&(_, item)| {
                own.as_ref()
                    .is_none_or(|(start, _)| item.range.start >= *start)
            })
            .collect();
        let binding = own.map_or(Lookup::No, |(_, value)| Lookup::Found(value));
        let Some(&(file, _)) = later.first() else {
            return Step::Done(binding);
        };
        // Source offsets cannot order different implementations.
        if (!self.files.for_types
            && (matches!(view, View::File(..))
                || later.len() != 1
                || !matches!(binding, Lookup::No)))
            || later.iter().any(|item| item.0 != file)
        {
            return Step::Done(Lookup::Unknown);
        }
        Step::Includes(later, binding)
    }

    /// Follow includes newest first without recursing down long chains.
    /// Only a proven miss resumes the earlier items in the enclosing module.
    fn follow<T>(
        &self,
        name: &str,
        view: &View,
        mut step: impl FnMut(&View) -> Step<'a, T>,
    ) -> Lookup<T> {
        let mut pending = Vec::new();
        let mut absent = HashSet::new();
        let mut next = step(view);
        let found = loop {
            match next {
                Step::Done(Lookup::No) => {
                    let Some((key, earlier)) = pending.pop() else {
                        return Lookup::No;
                    };
                    self.following.borrow_mut().remove(&key);
                    // A shared include in a diamond is not a cycle.
                    absent.insert(key);
                    next = earlier;
                }
                Step::Done(answer) => break answer,
                Step::Includes(mut items, binding) => {
                    let Some((file, item)) = items.pop() else {
                        next = Step::Done(binding);
                        continue;
                    };
                    next = Step::Includes(items, binding);
                    let key = (file, item.range.start, name.to_owned());
                    if absent.contains(&key) {
                        continue;
                    }
                    if item.applied && !self.files.for_types {
                        break Lookup::Unknown;
                    }
                    let target = match self.opened_module(file, item) {
                        Lookup::Found(v) if self.files.for_types && self.external(&v) => {
                            break Lookup::Unknown
                        }
                        Lookup::Found(v) => v,
                        Lookup::No if !self.files.for_types => break Lookup::No,
                        _ => break Lookup::Unknown,
                    };
                    if !self.following.borrow_mut().insert(key.clone()) {
                        break Lookup::Unknown;
                    }
                    pending.push((key, next));
                    // opened_module already followed the path and applied the
                    // functor. Its result must not be reopened as a bare functor.
                    next = if self.files.for_types {
                        step(&target)
                    } else if let Some(view) = self.view(target, false) {
                        step(&view)
                    } else {
                        break Lookup::Unknown;
                    };
                }
            }
        };
        let mut following = self.following.borrow_mut();
        for (key, _) in pending {
            following.remove(&key);
        }
        found
    }

    /// The module `segment` declared in a module.
    fn child(&self, view: &View, segment: &str) -> Lookup<View> {
        // A signature naming the child commits lookup to that provider.
        // Carry its narrower signature through aliases and included modules.
        let mut limits = Vec::new();
        let found = self.follow(segment, view, |view| {
            let View::Restricted(inner, specs) = view else {
                return self.child_step(view, segment);
            };
            let start = limits.len();
            for spec in specs {
                let Some(child) = spec.modules.get(segment) else {
                    limits.truncate(start);
                    return Step::Done(spec.missing());
                };
                if limits.len() == NESTING {
                    return Step::Done(Lookup::Unknown);
                }
                limits.push(child.clone());
            }
            self.child_step(inner, segment).required()
        });
        match found {
            Lookup::Found(raw) if !limits.is_empty() => self
                .view(raw, false)
                .and_then(|v| v.restrict(&limits))
                .map_or(Lookup::Unknown, Lookup::Found),
            other => other,
        }
    }

    fn child_step(&self, view: &View, segment: &str) -> Step<'a, View> {
        match view {
            View::Restricted(..) => Step::Done(Lookup::Unknown), // handled by child
            // A path nested deeper than NESTING cannot tell.
            View::File(_, path) if path.len() >= NESTING => Step::Done(Lookup::Unknown),
            View::File(module, path) => {
                let Lookup::Found(includes) = self.files.includes(module, path) else {
                    return Step::Done(Lookup::Unknown);
                };
                let own = if self.files.for_types {
                    match self.files.type_child(module, segment) {
                        Lookup::Found(pair) => Some(pair),
                        Lookup::No => None,
                        Lookup::Unknown => return Step::Done(Lookup::Unknown),
                    }
                } else {
                    let mut inner = path.clone();
                    inner.push(segment.to_owned());
                    self.files
                        .declares(module, &inner)
                        .map(|at| (at, View::File(module.clone(), inner)))
                };
                self.provided(view, includes.into_iter(), own)
            }
            &View::Local(file, i) => {
                let Some(tree) = self.files.tree(file) else {
                    return Step::Done(Lookup::Unknown);
                };
                let m = &tree.declared[i];
                let own = tree
                    .child(Some(m.scope.start), segment)
                    .map(|j| (tree.declared[j].range.start, View::Local(file, j)));
                self.provided(
                    view,
                    tree.includes_of(Some(m.scope.start)).map(|o| (file, o)),
                    own,
                )
            }
        }
    }

    /// The value bindings a module provides among same-named candidates:
    /// in a module of the file its last one, in another file's module each
    /// declared directly in the module at that path.
    fn member<'s>(&self, view: &View, candidates: &[&'s Symbol]) -> Lookup<Vec<&'s Symbol>> {
        let name = candidates.first().map_or("", |s| s.name.as_str());
        self.follow(name, view, |view| self.member_step(view, candidates, false))
    }

    fn member_step<'s>(
        &self,
        view: &View,
        candidates: &[&'s Symbol],
        types: bool,
    ) -> Step<'a, Vec<&'s Symbol>> {
        let eligible = |s: &&Symbol| {
            if types {
                is_type(s)
            } else {
                matches!(s.kind.as_str(), "function" | "method")
            }
        };
        match view {
            View::Restricted(inner, specs) => {
                let Some(first) = candidates.first() else {
                    return Step::Done(Lookup::No);
                };
                for spec in specs {
                    if !spec.types.contains(&first.name) {
                        return Step::Done(spec.missing());
                    }
                }
                self.member_step(inner, candidates, types).required()
            }
            // A path nested deeper than NESTING cannot tell.
            View::File(_, path) if path.len() >= NESTING => Step::Done(Lookup::Unknown),
            View::File(module, path) => {
                let Lookup::Found(includes) = self.files.includes(module, path) else {
                    return Step::Done(Lookup::Unknown);
                };
                let found: Vec<_> = candidates
                    .iter()
                    .copied()
                    .filter(eligible)
                    .filter(|s| {
                        s.language == "OCaml"
                            && module.eq_ignore_ascii_case(root(&s.file_path))
                            && !self.files.owners.contains(s.container_id.as_str())
                            && if types {
                                self.files
                                    .by_path
                                    .get(s.file_path.as_str())
                                    .and_then(|&file| self.files.tree(file))
                                    .and_then(|tree| tree.type_owners.get(&s.source_start_byte))
                                    == Some(&None)
                            } else {
                                self.files
                                    .chain(&s.container_id)
                                    .is_some_and(|c| c == *path)
                            }
                            && !self.files.is_opened_value(s)
                    })
                    .collect();
                // Each implementation decides its own member: its latest
                // binding, unless an `include` after it may replace it.
                let mut files: Vec<&str> = found.iter().map(|s| s.file_path.as_str()).collect();
                files.extend(
                    includes
                        .iter()
                        .map(|&(file, _)| self.files.sources[file].path.as_str()),
                );
                files.sort_unstable();
                files.dedup();
                let mut out = Vec::new();
                // A paired signature describes the same compilation unit.
                // Never choose one implementation's include over another's.
                let unique = files.len() == 1
                    || types && files.len() == 2 && stem(files[0]) == stem(files[1]);
                for file in files {
                    let own = (found.iter().copied())
                        .filter(|s| s.file_path == file)
                        .max_by_key(|s| s.source_start_byte)
                        .map(|s| (s.source_start_byte, vec![s]));
                    let items = includes
                        .iter()
                        .filter(|&&(i, _)| self.files.sources[i].path == file)
                        .copied();
                    match self.provided(view, items, own) {
                        Step::Done(Lookup::Found(found)) => out.extend(found),
                        Step::Done(Lookup::No) => {}
                        step if unique => return step,
                        _ => return Step::Done(Lookup::Unknown),
                    }
                }
                Step::Done(if out.is_empty() {
                    Lookup::No
                } else {
                    Lookup::Found(out)
                })
            }
            &View::Local(file, i) => {
                let Some(tree) = self.files.tree(file) else {
                    return Step::Done(Lookup::Unknown);
                };
                let m = &tree.declared[i];
                let container = if types {
                    None
                } else {
                    let Some(symbol) = self.modules.get(&(m.range.start, m.range.end)) else {
                        return Step::Done(Lookup::Unknown);
                    };
                    Some(symbol.id.as_str())
                };
                let own = candidates
                    .iter()
                    .copied()
                    .filter(eligible)
                    .filter(|s| {
                        if types {
                            return s.file_path == self.files.sources[file].path
                                && tree.type_owners.get(&s.source_start_byte) == Some(&Some(i));
                        }
                        Some(s.container_id.as_str()) == container && !self.files.is_opened_value(s)
                    })
                    .max_by_key(|s| s.source_start_byte)
                    .map(|s| (s.source_start_byte, vec![s]));
                self.provided(
                    view,
                    tree.includes_of(Some(m.scope.start)).map(|o| (file, o)),
                    own,
                )
            }
        }
    }

    /// The local opens that hold code at `at`, nearest first. None when
    /// they nest too deep to tell.
    fn local_opens(&self, at: usize) -> Option<Vec<&'a LocalOpen>> {
        let Some(tree) = self.tree() else {
            return Some(Vec::new());
        };
        let holders = tree.nested_opens.holding(at, NESTING)?;
        Some(holders.into_iter().map(|i| &tree.local_opens[i]).collect())
    }

    /// The `open` and `include` items of the file and of each declared
    /// structure that holds code at `at`, before it, the latest first.
    /// None when the modules nest too deep to tell.
    fn opens_before(&self, tree: &'a Modules, at: usize) -> Option<Vec<&'a Open>> {
        let enclosing = tree.nested_declared.holding(at, NESTING)?;
        let owners = (enclosing.into_iter())
            .map(|i| Some(tree.declared[i].scope.start))
            .chain([None]);
        let mut out: Vec<_> = owners
            .flat_map(|owner| tree.opens_of.get(&owner).into_iter().flatten())
            .map(|&i| &tree.opens[i])
            .filter(|o| o.range.end <= at && o.scope > at)
            .collect();
        out.sort_by_key(|o| std::cmp::Reverse(o.range.start));
        out.dedup_by_key(|o| o.range.start);
        Some(out)
    }

    /// The module a name binds in scope at code `at`. First each local open
    /// that holds the code, nearest first: one whose module provides the
    /// name binds it, one whose module the repository does not hold may.
    /// Then the latest item before the code that binds the name, in the
    /// file or in a declared structure that encloses the code. That is a
    /// module definition, or an `open` or `include` of a module that
    /// provides the name. A module that holds the code is not yet bound,
    /// unless it is recursive. An open of a module outside the repository
    /// is taken to provide nothing. No when nothing binds it.
    fn bound(&self, at: usize, name: &str) -> Lookup<View> {
        let Some(tree) = self.tree() else {
            return Lookup::No;
        };
        let mut unknown = false;
        let Some(local_opens) = self.local_opens(at) else {
            return Lookup::Unknown;
        };
        for o in local_opens {
            // A local module, pattern or parameter nearer than the open
            // may bind the name.
            if tree.rebound(name, o.scope.start, at) || tree.shielded(o.scope.start, at) {
                return Lookup::Unknown;
            }
            let opened = match &o.path {
                Some(path) => self.path(o.start, path, false),
                None => Lookup::Unknown,
            };
            match opened {
                Lookup::Found(v) if !self.external(&v) => match self.child(&v, name) {
                    // A nearer open may have provided the name.
                    Lookup::Found(_) if unknown => return Lookup::Unknown,
                    Lookup::Found(module) => return Lookup::Found(module),
                    Lookup::No => {}
                    Lookup::Unknown => unknown = true,
                },
                Lookup::No => {}
                _ => unknown = true,
            }
        }
        // Over a module of the file, a local open that may provide the
        // name makes it unknown; another file's module stays.
        match self.bound_by_items(tree, at, name) {
            Lookup::Found(_) if unknown => Lookup::Unknown,
            found => found,
        }
    }

    fn bound_by_items(&self, tree: &'a Modules, at: usize, name: &str) -> Lookup<View> {
        let (Some(file), Some(enclosing)) = (self.file, tree.nested_declared.holding(at, NESTING))
        else {
            return Lookup::Unknown;
        };
        let enclosing: HashSet<usize> = (enclosing.into_iter())
            .map(|i| tree.declared[i].scope.start)
            .collect();
        // A module definition is in effect from its end to the end of the
        // structure that holds it, and in its own body when recursive.
        let declared = (tree.named.get(name).into_iter().flatten())
            .map(|&i| (i, &tree.declared[i]))
            .filter(|(_, m)| {
                (m.range.end <= at || m.recursive && m.range.start < at)
                    && m.owner.is_none_or(|start| enclosing.contains(&start))
            })
            .max_by_key(|(_, m)| m.range.start);
        let Some(opens) = self.opens_before(tree, at) else {
            return Lookup::Unknown;
        };
        let opens = (opens.into_iter())
            .filter(|o| declared.is_none_or(|(_, m)| o.range.start > m.range.start));
        let mut found = declared.map(|(i, m)| {
            let bound = if m.range.end <= at {
                m.range.end
            } else {
                m.range.start
            };
            (bound, View::Local(file, i))
        });
        // Over a module of the file, an open that may provide the name, a
        // module outside the repository included, makes it unknown. Without
        // one, the name stays another file's module, as an open whose
        // contents are unknown is taken to provide no module.
        for o in opens {
            let opened = match self.opened_module(file, o) {
                Lookup::Found(v) if !self.external(&v) => v,
                Lookup::No => continue,
                _ if declared.is_some() => return Lookup::Unknown,
                _ => continue,
            };
            match self.child(&opened, name) {
                Lookup::Found(module) => {
                    found = Some((o.range.end, module));
                    break;
                }
                Lookup::No => {}
                Lookup::Unknown if declared.is_some() => return Lookup::Unknown,
                Lookup::Unknown => {}
            }
        }
        let Some((bound, module)) = found else {
            // A functor parameter, a local module or a packed module of
            // that name in effect at the code binds it.
            let named = (tree.binders(Kind::Module, name, 0, at)).any(|b| b.name.is_some());
            return if named { Lookup::Unknown } else { Lookup::No };
        };
        // A local module, a packed module pattern or a functor parameter
        // after the binding, in effect in the code, may bind
        // another module of that name.
        if tree.rebound(name, bound, at) {
            return Lookup::Unknown;
        }
        Lookup::Found(module)
    }

    /// The module an `open` or `include` item brings in: a plain path, or
    /// the structure of the functor it applies.
    fn opened_module(&self, file: usize, o: &Open) -> Lookup<View> {
        if let Some(i) = o.inline {
            return self
                .view(View::Local(file, i), false)
                .map_or(Lookup::Unknown, Lookup::Found);
        }
        match &o.path {
            Some(path) => self.path_in(file, o.range.start, path, o.applied),
            None => Lookup::Unknown,
        }
    }

    /// Whether a module is another file's that the repository does not hold.
    fn external(&self, view: &View) -> bool {
        let view = match view {
            View::Restricted(inner, _) => inner.as_ref(),
            other => other,
        };
        matches!(view, View::File(module, _) if !self.files.roots.contains(&module.to_ascii_lowercase()))
    }

    /// What an open brings a bare name: the member of its module, No when
    /// its module is in the repository and lacks the name, and Unknown
    /// when its module may provide the name: a module outside the
    /// repository, a functor parameter or a module expression other than a
    /// path.
    fn through<'s>(
        &self,
        path: Option<&str>,
        at: usize,
        applied: bool,
        candidates: &[&'s Symbol],
    ) -> Lookup<Vec<&'s Symbol>> {
        let Some(path) = path else {
            return Lookup::Unknown;
        };
        match self.path(at, path, applied) {
            Lookup::Found(v) if self.external(&v) => Lookup::Unknown,
            Lookup::Found(v) => self.member(&v, candidates),
            Lookup::No => Lookup::No,
            Lookup::Unknown => Lookup::Unknown,
        }
    }

    /// What a bare name at `site` in the code of `from` binds, walking the
    /// scopes from the call outward:
    /// 1. a local value (parameter, `let`, pattern variable) and
    /// 2. a local open (`let open M in`, `M.( ... )`), whichever holds the
    ///    call nearer, innermost first: a local value binds no call target;
    /// 3. the latest binding of the file or of a module that encloses the
    ///    caller, or a later `open` or `include` of such a structure, the
    ///    latest first.
    ///
    /// An open whose module provides the name binds it, one whose module
    /// is in the repository and lacks the name passes it on, and any other
    /// may provide it, so nothing is bound. Unknown when nothing may be
    /// bound; No when nothing binds the name.
    fn bare<'s>(
        &self,
        from: &Symbol,
        site: usize,
        name: &str,
        candidates: &[&'s Symbol],
    ) -> Lookup<(Vec<&'s Symbol>, How)> {
        let Some(tree) = self.tree() else {
            return Lookup::No;
        };
        let local = (tree.binders(Kind::Value, name, 0, site))
            .map(|b| b.scope.start)
            .max();
        let Some(local_opens) = self.local_opens(site) else {
            return Lookup::Unknown;
        };
        for o in local_opens {
            if local.is_some_and(|start| start > o.scope.start) {
                break;
            }
            // The items of a structure inside the open come first.
            if tree.shielded(o.scope.start, site) {
                return Lookup::Unknown;
            }
            match self.through(o.path.as_deref(), o.start, false, candidates) {
                Lookup::Found(found) => return Lookup::Found((found, How::Opened)),
                Lookup::No => {}
                Lookup::Unknown => return Lookup::Unknown,
            }
        }
        if local.is_some() {
            return Lookup::Unknown;
        }
        let at = from.source_start_byte;
        let visible = candidates
            .iter()
            .copied()
            .filter(|s| {
                s.file_path == from.file_path
                    && tree
                        .opened_until(s.source_start_byte)
                        .is_none_or(|end| at < end)
                    && self.visible_at(s, at)
            })
            .max_by_key(|s| s.source_start_byte);
        let after = visible.map_or(0, |s| s.source_start_byte);
        let Some(opens) = self.opens_before(tree, at) else {
            return Lookup::Unknown;
        };
        for o in opens.into_iter().filter(|o| o.range.start >= after) {
            match self.through(o.path.as_deref(), o.range.start, o.applied, candidates) {
                Lookup::Found(found) => return Lookup::Found((found, How::Opened)),
                Lookup::No => {}
                Lookup::Unknown => return Lookup::Unknown,
            }
        }
        match visible {
            Some(visible) => Lookup::Found((vec![visible], How::Visible)),
            None => Lookup::No,
        }
    }
}

/// Adds the targets a site reaches that no other site reached.
fn add<'s>(targets: &mut Vec<(&'s Symbol, How)>, found: Vec<&'s Symbol>, how: How) {
    for s in found {
        if !targets.iter().any(|(t, _)| t.id == s.id) {
            targets.push((s, how));
        }
    }
}

/// How the target of a call was found.
#[derive(Clone, Copy)]
enum How {
    /// A qualified name of a module of the same file.
    Local,
    /// A qualified name of another file's module.
    Qualified,
    /// A bare name bound by the file.
    Visible,
    /// A bare name an `open` or `include` brings into scope.
    Opened,
}

fn keyword(word: &str) -> bool {
    matches!(
        word,
        "and"
            | "as"
            | "assert"
            | "begin"
            | "class"
            | "constraint"
            | "do"
            | "done"
            | "downto"
            | "else"
            | "end"
            | "exception"
            | "external"
            | "false"
            | "for"
            | "fun"
            | "function"
            | "functor"
            | "if"
            | "in"
            | "include"
            | "inherit"
            | "initializer"
            | "lazy"
            | "let"
            | "match"
            | "method"
            | "module"
            | "mutable"
            | "new"
            | "nonrec"
            | "object"
            | "of"
            | "open"
            | "or"
            | "private"
            | "rec"
            | "sig"
            | "struct"
            | "then"
            | "to"
            | "true"
            | "try"
            | "type"
            | "val"
            | "virtual"
            | "when"
            | "while"
            | "with"
    )
}

fn reference_target(symbol: &Symbol) -> bool {
    let sig = symbol.signature.trim();
    if sig.is_empty() || sig.contains(" = fun ") || sig.contains(" -> ") {
        return true;
    }
    for prefix in ["let rec ", "let ", "and "] {
        let Some(after) = sig
            .strip_prefix(prefix)
            .and_then(|s| s.trim().strip_prefix(&symbol.name))
            .map(str::trim)
        else {
            continue;
        };
        if after.is_empty() || after.starts_with('=') {
            return false;
        }
        return !after.starts_with(':') || after.contains("->") || after.contains("= fun");
    }
    false
}

/// The code an OCaml file runs at its top level, such as the body of
/// `let () = main ()`, item by item from the syntax tree whatever lines it
/// spans. A file whose tree has an error gives none.
pub(super) fn top_level_items(file: &File, source: &str) -> Vec<std::ops::Range<usize>> {
    if file.path.ends_with(".mli") {
        return Vec::new();
    }
    if source.as_bytes() == file.content {
        if let Some(view) = crate::syntax::ocaml_modules::implementation(file) {
            return view.items.clone();
        }
    }
    crate::syntax::ocaml_top_level(source.as_bytes()).unwrap_or_default()
}

/// Applications in one top-level item are calls from the file. The item
/// sees only the bindings declared before it, so a later `let helper` does
/// not shadow an opened module's `helper`.
pub(super) fn scan_item(
    file: &File,
    source: &str,
    item: std::ops::Range<usize>,
    global: &ByName,
    scope: &Scope<'_>,
    full: bool,
    emit: &mut dyn FnMut(Relation),
) {
    let Some(code) = source.get(item.clone()) else {
        return;
    };
    let from = Symbol {
        id: file.id.clone(),
        kind: "function".into(),
        file_path: file.path.as_str().into(),
        end_line: 1 + source[..item.start].matches('\n').count(),
        // The item sees the bindings that end before it starts.
        source_start_byte: item.start,
        source_end_byte: item.end,
        ..Default::default()
    };
    scan(&from, code, global, scope, full, &mut |mut r| {
        r.confidence = r.confidence.min(0.8);
        r.reason = "top-level call expression resolved to symbol".into();
        for e in &mut r.evidence {
            if e.kind == "call_site" {
                *e = Evidence::new("top_level_call_site", &file.path, 0, 0, &e.detail);
            }
        }
        emit(r)
    });
}

pub(super) fn scan(
    from: &Symbol,
    block: &str,
    global: &ByName,
    scope: &Scope<'_>,
    full: bool,
    emit: &mut dyn FnMut(Relation),
) {
    if !matches!(from.kind.as_str(), "function" | "method") || from.file_path.ends_with(".mli") {
        return;
    }
    let body = scope.own_body(from, block);
    // Blanked to the same length, so a site's offset is its place in the
    // source.
    let code =
        re!(r#"(?s)\(\*.*?\*\)|"(?:\\.|[^"\\])*""#).replace_all(&body, |c: &regex::Captures| {
            let n = c[0].len();
            if c[0].starts_with('"') {
                format!("\"{}\"", " ".repeat(n - 2))
            } else {
                " ".repeat(n)
            }
        });
    let mut sites = BTreeMap::new();
    let mut previous = 0;
    let mut binder = false;
    for cap in re!(r"\b((?:[A-Z][\w']*\.)*)([a-z_][\w']*)").captures_iter(&code) {
        let (Some(m), Some(prefix), Some(token)) = (cap.get(0), cap.get(1), cap.get(2)) else {
            continue;
        };
        let gap = &code[previous..m.start()];
        previous = m.end();
        if gap.contains('=') || gap.contains("->") {
            binder = false
        }
        let path = prefix.as_str().trim_end_matches('.');
        let name = token.as_str();
        // The `val` of `(val e : S)` unpacks a module and binds nothing.
        let unpacks = || {
            let at = from.source_start_byte + m.start();
            (scope.tree()).is_some_and(|t| t.packed.iter().any(|r| r.contains(&at)))
        };
        if matches!(
            name,
            "let" | "and" | "fun" | "function" | "method" | "external" | "val"
        ) && !(name == "val" && unpacks())
        {
            binder = true
        }
        // `let open M in` binds no name.
        if name == "in" {
            binder = false
        }
        if binder || keyword(name) || !global.contains_key(name) {
            continue;
        }
        let before = &code[..m.start()];
        if before.ends_with(['.', '~', '?', '\x60', '#', '\'', '%']) {
            continue;
        }
        let left = before.trim_end();
        let right = code[m.end()..].trim_start();
        let prev = left
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        let next = right
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        // Boolean constructors and prefix reference reads can start
        // arguments. Keep infix inequality (!=) out of the latter.
        let deref = right.strip_prefix('!').is_some_and(|s| {
            s.trim_start()
                .starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '('))
        });
        let arg = deref
            || matches!(next, "true" | "false")
            || right.starts_with("@@")
            || right.starts_with(|c: char| "([{~?\"\x60'".contains(c))
            || !next.is_empty() && !keyword(next);
        let expr = left.ends_with(|c: char| c.is_alphanumeric() || "_')]}".contains(c));
        let applied = left.ends_with("|>")
            || (arg && (!path.is_empty() || (!expr || keyword(prev)) && !left.ends_with(':')));
        let reference = path.is_empty()
            && expr
            && (arg || right.is_empty() || right.starts_with([';', ')', ']', '}', ',', '|']));
        if applied || reference {
            let site = sites.entry((path, name)).or_insert((!applied, Vec::new()));
            site.0 &= !applied;
            site.1.push(from.source_start_byte + m.start());
        }
    }
    for ((path, name), (reference, offsets)) in sites {
        let candidates = global[name].as_slice();
        let at = from.source_start_byte..from.source_end_byte;
        let tree = scope.tree().is_some();
        // Each site is looked up where it is; a target reached from two
        // sites is one edge.
        let mut targets = Vec::new();
        let root_of = |s: &Symbol, module: &str| {
            module.eq_ignore_ascii_case(root(&s.file_path)) && !scope.files.is_opened_value(s)
        };
        // Non-recursive right-hand sides see the previous binding. Pick
        // the nearest declaration before applying the callable-value test:
        // a nearer value must not expose an older function.
        let visible = || {
            candidates
                .iter()
                .copied()
                .filter(|s| s.file_path == from.file_path && scope.visible_at(s, at.start))
                .max_by_key(|s| s.source_start_byte)
        };
        if !path.is_empty() && tree {
            // Every name of the qualifier decides the module, and a module
            // of this file hides another file of the same name.
            for &site in &offsets {
                let Lookup::Found(view) = scope.qualifier(site, path) else {
                    continue;
                };
                let Lookup::Found(found) = scope.member(&view, candidates) else {
                    continue;
                };
                let how = match view {
                    View::Local(..) | View::Restricted(..) => How::Local,
                    View::File(..) => How::Qualified,
                };
                add(&mut targets, found, how);
            }
        } else if !path.is_empty() {
            // Without a tree the qualifier is matched against file names.
            let module = path.split('.').next().unwrap_or_default();
            let found = candidates.iter().copied().filter(|s| root_of(s, module));
            add(&mut targets, found.collect(), How::Qualified);
        } else if tree {
            for &site in &offsets {
                if let Lookup::Found((found, how)) = scope.bare(from, site, name, candidates) {
                    add(&mut targets, found, how);
                }
            }
        } else if let Some(visible) = visible() {
            add(&mut targets, vec![visible], How::Visible);
        } else {
            let opened = |s: &&Symbol| scope.opens.iter().any(|m| root_of(s, m));
            let found = candidates.iter().copied().filter(opened);
            add(&mut targets, found.collect(), How::Opened);
        }
        let eligible = targets.into_iter().filter(|(s, _)| {
            s.language == "OCaml"
                && (!full || !reference || reference_target(s))
                && s.id != from.id
                && matches!(s.kind.as_str(), "function" | "method")
        });
        let target = |how: How| match how {
            How::Local => (
                0.92,
                "qualified application resolved to a module of the same file",
                "file",
                "exact",
            ),
            How::Qualified => (
                0.90,
                "qualified application resolved to the module named by the qualifier",
                "module",
                "exact",
            ),
            How::Visible => (
                0.92,
                "bare application resolved to same-file let binding",
                "file",
                "exact",
            ),
            How::Opened => (
                0.84,
                "bare application resolved through open module",
                "module",
                "import_resolved",
            ),
        };
        let targets: Vec<_> = eligible.map(|(to, how)| (to, target(how))).collect();
        let implementation = targets.iter().any(|(s, _)| s.file_path.ends_with(".ml"));
        for (to, (confidence, reason, scope, resolution)) in targets {
            if implementation && to.file_path.ends_with(".mli") {
                continue;
            }
            let reason = if reference {
                "callable value reference resolved to OCaml symbol"
            } else {
                reason
            };
            let mut r = resolved_call(from, to, confidence, reason, scope, resolution);
            let detail = if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}.{name}")
            };
            r.evidence
                .push(Evidence::symbol("call_site", from, &detail));
            emit(r);
        }
    }
}

#[test]
fn ocaml_parallel_lets_and_prefix_arguments_follow_scope() {
    let src = "let prior x = x
let prior x = not x
and other x = prior true
and third x = other false
let invoke x = other !x
let shadow other x = other !x
let neq x = other != x
module M = struct
  let left x = x
  and right x = left false
  let use x = left !x
end";
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "bindings.ml".into(),
            id: "file:bindings.ml".into(),
            language: "OCaml".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let f = &inv.files[0];
    let fs = files(&inv.files);
    let scope = scope(&f.path, src, &f.symbols, &fs);
    let mut candidates = ByName::new();
    let mut lines = HashMap::new();
    for s in &f.symbols {
        candidates.entry(s.name.as_str()).or_default().push(s);
        lines.insert(s.id.as_str(), s.start_line);
    }
    let mut pairs = Vec::new();
    for s in &f.symbols {
        scan(
            s,
            &src[s.source_start_byte..s.source_end_byte],
            &candidates,
            &scope,
            true,
            &mut |r| {
                pairs.push((lines[r.from_id.as_str()], lines[r.to_id.as_str()]));
            },
        );
    }
    pairs.sort_unstable();
    assert_eq!(pairs, [(3, 1), (5, 3), (11, 9)]);
}

#[test]
fn ocamlc_recursive_group_calls_cross_distinct_binding_spans() {
    // ocamlc -dtypedtree on corpus 1573 gives two Tpat_var entries and
    // reciprocal Texp_ident occurrences under one Tstr_value Rec.
    let src = "let rec even n = if n = 0 then true else odd (n - 1)
and odd n = if n = 0 then false else even (n - 1)";
    for full in [false, true] {
        let mut inv = Inventory {
            full,
            files: vec![File {
                path: "a.ml".into(),
                id: "file:a.ml".into(),
                language: "OCaml".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut bindings = inv.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == "function")
            .map(|s| (s.name.as_str(), s.start_line, s.end_line))
            .collect::<Vec<_>>();
        bindings.sort_unstable();
        assert_eq!(bindings, [("even", 1, 1), ("odd", 2, 2)]);
        let mut calls = Vec::new();
        crate::next::link::resolve_with_sites(
            &mut inv,
            |r| {
                if r.kind == "CALLS" {
                    assert_eq!(r.resolution, "exact");
                    assert_eq!(r.confidence, 0.92);
                    calls.push((r.from_id, r.to_id));
                }
            },
            None,
        );
        for (from, to) in [(":even", ":odd"), (":odd", ":even")] {
            assert!(
                calls
                    .iter()
                    .any(|(a, b)| a.ends_with(from) && b.ends_with(to)),
                "full={full}: {calls:?}"
            );
        }
    }
}

#[cfg(test)]
#[path = "../../../edges/ocaml_tests.rs"]
mod ocaml_tests;

#[cfg(test)]
thread_local! {
    /// The trees read and the module paths resolved and kept, as (place,
    /// path).
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RESOLVED: std::cell::RefCell<Vec<(usize, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
