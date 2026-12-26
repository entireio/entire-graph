//! OCaml distinguishes the head of an application from a callable argument.
//! A local let binding shadows candidates introduced by an open declaration.
//! Every name of a qualifier decides the target, through the modules of the
//! file and of other files, their aliases and functor applications. An
//! `open` or `include` brings a module's bindings into scope.
use super::*;
use std::collections::BTreeMap;
use std::ops::Range;

pub(super) struct Scope<'a> {
    source: &'a str,
    /// The modules opened anywhere, by text, for a file whose tree has an
    /// error.
    opens: Vec<&'a str>,
    methods: BTreeMap<usize, usize>,
    /// The file's module symbols by their span.
    modules: HashMap<(usize, usize), &'a Symbol>,
    /// The modules of every OCaml file.
    files: &'a Files<'a>,
    /// What the syntax tree says about the file's modules, read at the
    /// first call. None when the tree has an error.
    tree: std::cell::OnceCell<Option<Modules>>,
}

use crate::syntax::ocaml_modules::{Body, LocalOpen, Module, Modules, Open};

/// The module symbols of every OCaml file, so a path into another file's
/// module is matched name by name.
pub(super) struct Files<'a> {
    /// Each module symbol's name, container, file and start by its ID.
    modules: HashMap<&'a str, (&'a str, &'a str, &'a str, usize)>,
    /// The IDs of the module symbols of each name.
    named: HashMap<&'a str, Vec<&'a str>>,
    /// The module name of each OCaml file, in lower case.
    roots: HashSet<String>,
    /// Each implementation's source, and its tree once read.
    sources: Vec<(&'a str, &'a [u8])>,
    trees: std::cell::RefCell<HashMap<String, Option<Modules>>>,
}

pub(super) fn files(files: &[File]) -> Files<'_> {
    let ocaml = files.iter().filter(|f| f.language == "OCaml");
    let mut out = Files {
        modules: HashMap::new(),
        named: HashMap::new(),
        sources: ocaml
            .clone()
            .filter(|f| f.path.ends_with(".ml"))
            .map(|f| (f.path.as_str(), f.content.as_slice()))
            .collect(),
        trees: Default::default(),
        roots: ocaml
            .clone()
            .map(|f| root(&f.path).to_ascii_lowercase())
            .collect(),
    };
    for s in ocaml
        .flat_map(|f| &f.symbols)
        .filter(|s| s.kind == "module")
    {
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

/// The module name a file defines, `geo` for `lib/geo.ml`.
fn root(path: &str) -> &str {
    stem(path).rsplit('/').next().unwrap_or_default()
}

impl Files<'_> {
    /// The names of the modules from the file down to a container,
    /// outermost first.
    fn chain(&self, container: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut at = container;
        while let Some(&(name, outer, _, _)) = self.modules.get(at) {
            if out.len() > 32 {
                break;
            }
            out.push(name);
            at = outer;
        }
        out.reverse();
        out
    }

    /// Where a file of that module name declares a module at the path,
    /// its latest declaration.
    fn declares(&self, module: &str, path: &[String]) -> Option<usize> {
        let ids = path.last().and_then(|last| self.named.get(last.as_str()))?;
        ids.iter()
            .filter_map(|&id| {
                let &(_, _, file, start) = self.modules.get(id)?;
                (module.eq_ignore_ascii_case(root(file)) && self.chain(id) == path).then_some(start)
            })
            .max()
    }

    /// The starts of the `include` items of the module at a path in each
    /// implementation of that module name, read from its tree. Unknown when
    /// one of them declares it as something other than a structure or a
    /// functor, such as an alias or a functor application, or holds an
    /// `include` that may bring anything. A file whose tree has an error,
    /// or that lacks the module, tells nothing.
    fn includes(&self, module: &str, path: &[String]) -> Lookup<Vec<usize>> {
        let mut out = Vec::new();
        let mut trees = self.trees.borrow_mut();
        'files: for &(file, source) in &self.sources {
            if !module.eq_ignore_ascii_case(root(file)) {
                continue;
            }
            let tree = trees
                .entry(file.to_owned())
                .or_insert_with(|| crate::syntax::ocaml_modules::read(source));
            let Some(tree) = tree else {
                continue;
            };
            let mut owner = None;
            for name in path {
                let found = tree
                    .declared
                    .iter()
                    .filter(|m| m.owner == owner && m.name == *name)
                    .max_by_key(|m| m.range.start);
                match found {
                    None => continue 'files,
                    Some(m) if matches!(m.body, Body::Structure | Body::Functor) => {
                        owner = Some(m.range.start)
                    }
                    Some(_) => return Lookup::Unknown,
                }
            }
            for o in tree.opens.iter().filter(|o| o.include && o.owner == owner) {
                if o.applied || o.path.is_none() {
                    return Lookup::Unknown;
                }
                out.push(o.range.start);
            }
        }
        Lookup::Found(out)
    }
}

/// A module a qualified name reaches.
#[derive(Clone)]
enum View<'t> {
    /// A module of the file. Once followed through aliases and
    /// applications ([`Scope::view`]), a `struct ... end` module or the
    /// structure of a functor reached through its application.
    Local(&'t Module),
    /// The module at a path inside another file's module, the file itself
    /// for an empty path.
    File(String, Vec<String>),
}

/// What a name looked up in a module, or in scope, leads to.
enum Lookup<T> {
    Found(T),
    /// The module cannot provide the name.
    No,
    /// The engine cannot tell whether, or what, the module provides.
    Unknown,
}

pub(super) fn scope<'a>(source: &'a str, symbols: &'a [Symbol], files: &'a Files<'a>) -> Scope<'a> {
    let mut modules = HashMap::new();
    for s in symbols.iter().filter(|s| s.kind == "module") {
        modules
            .entry((s.source_start_byte, s.source_end_byte))
            .or_insert(s);
    }
    Scope {
        modules,
        files,
        tree: std::cell::OnceCell::new(),
        source,
        opens: re!(r"(?m)^\s*open!?\s+([A-Z][\w']*)")
            .captures_iter(source)
            .map(|c| c.get(1).unwrap().as_str())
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
            && self
                .modules
                .iter()
                .any(|(&(start, end), m)| m.id == binding.container_id && start <= at && at < end)
    }

    fn visible_at(&self, binding: &Symbol, at: usize) -> bool {
        if binding.source_end_byte <= at {
            return binding.kind == "function";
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

impl Scope<'_> {
    fn tree(&self) -> Option<&Modules> {
        self.tree
            .get_or_init(|| crate::syntax::ocaml_modules::read(self.source.as_bytes()))
            .as_ref()
    }

    /// The module a dotted path names from code at `at`, followed through
    /// aliases, and through applications to a functor's structure. The
    /// first name is looked up in scope ([`Self::bound`]); a name no item
    /// of the file binds is another file's module. No when the path leads
    /// out of the repository.
    fn path(&self, at: Range<usize>, path: &str, functor: bool, depth: usize) -> Lookup<View<'_>> {
        if depth > 8 {
            return Lookup::Unknown;
        }
        let mut segments = path.split('.').peekable();
        let first = segments.next().unwrap_or_default();
        let mut module = match self.bound(at, first, depth) {
            Lookup::Found(module) => module,
            Lookup::No => View::File(first.to_owned(), Vec::new()),
            Lookup::Unknown => return Lookup::Unknown,
        };
        loop {
            let last = segments.peek().is_none();
            let Some(view) = self.view(module, functor && last, depth) else {
                return Lookup::Unknown;
            };
            let Some(segment) = segments.next() else {
                return Lookup::Found(view);
            };
            module = match self.child(&view, segment, depth) {
                Lookup::Found(module) => module,
                other => return other,
            };
        }
    }

    /// The module whose members a module of the file exposes: itself for a
    /// structure, the target of an alias, the functor of an application.
    /// A functor itself is seen into only through an application.
    fn view<'t>(&'t self, module: View<'t>, functor: bool, depth: usize) -> Option<View<'t>> {
        let View::Local(m) = module else {
            return Some(module);
        };
        let at = m.range.start..m.range.start;
        let target =
            |path: &str, functor: bool| match self.path(at.clone(), path, functor, depth + 1) {
                Lookup::Found(v) => Some(v),
                _ => None,
            };
        match &m.body {
            Body::Structure => Some(module),
            Body::Functor if functor => Some(module),
            Body::Alias(path) => target(path, functor),
            // Another file's functor is seen as its module path.
            Body::Application(path) => target(path, true),
            _ => None,
        }
    }

    /// What a name binds in a structure that may `include` other modules:
    /// its own last binding, unless a later `include` may replace it.
    /// Without one, a single `include` of a plain path is followed.
    fn provided<'t, T>(
        &'t self,
        m: &Module,
        own: Option<(usize, T)>,
        depth: usize,
        follow: impl FnOnce(View<'t>) -> Lookup<T>,
    ) -> Lookup<T> {
        match (own, &m.includes[..]) {
            (Some((at, own)), includes) if includes.iter().all(|&(i, _)| i < at) => {
                Lookup::Found(own)
            }
            (None, []) => Lookup::No,
            (None, [(at, Some(path))]) if depth < 8 => {
                match self.path(*at..*at, path, false, depth + 1) {
                    Lookup::Found(v) => follow(v),
                    Lookup::No => Lookup::No,
                    Lookup::Unknown => Lookup::Unknown,
                }
            }
            _ => Lookup::Unknown,
        }
    }

    /// The module `segment` declared in a module.
    fn child<'t>(&'t self, view: &View<'t>, segment: &str, depth: usize) -> Lookup<View<'t>> {
        match view {
            View::File(module, path) => {
                // A module outside the repository, or one its file does
                // not declare, is taken to provide nothing.
                let includes = match self.files.includes(module, path) {
                    Lookup::Found(includes) => includes,
                    _ => return Lookup::Unknown,
                };
                let mut inner = path.clone();
                inner.push(segment.to_owned());
                let own = self.files.declares(module, &inner);
                match own {
                    Some(at) if includes.iter().all(|&i| i < at) => {
                        Lookup::Found(View::File(module.clone(), inner))
                    }
                    None if includes.is_empty() => Lookup::No,
                    _ => Lookup::Unknown,
                }
            }
            View::Local(m) => {
                let Some(tree) = self.tree() else {
                    return Lookup::Unknown;
                };
                let own = tree
                    .declared
                    .iter()
                    .filter(|c| c.owner == Some(m.range.start) && c.name == segment)
                    .max_by_key(|c| c.range.start)
                    .map(|c| (c.range.start, View::Local(c)));
                self.provided(m, own, depth, |v| match self.view(v, false, depth + 1) {
                    Some(v) => self.child(&v, segment, depth + 1),
                    None => Lookup::Unknown,
                })
            }
        }
    }

    /// The value bindings a module provides among same-named candidates:
    /// in a module of the file its last one, in another file's module each
    /// declared directly in the module at that path.
    fn member<'s>(
        &self,
        view: &View<'_>,
        candidates: &[&'s Symbol],
        depth: usize,
    ) -> Lookup<Vec<&'s Symbol>> {
        let callable = |s: &&Symbol| matches!(s.kind.as_str(), "function" | "method");
        match view {
            View::File(module, path) => {
                let includes = match self.files.includes(module, path) {
                    Lookup::Found(includes) => includes,
                    _ => return Lookup::Unknown,
                };
                let found: Vec<_> = candidates
                    .iter()
                    .copied()
                    .filter(callable)
                    .filter(|s| {
                        s.language == "OCaml"
                            && module.eq_ignore_ascii_case(root(&s.file_path))
                            && self.files.chain(&s.container_id) == *path
                    })
                    .collect();
                let last = found.iter().map(|s| s.source_start_byte).max();
                match last {
                    Some(at) if includes.iter().all(|&i| i < at) => Lookup::Found(found),
                    None if includes.is_empty() => Lookup::No,
                    _ => Lookup::Unknown,
                }
            }
            View::Local(m) => {
                let Some(symbol) = self.modules.get(&(m.range.start, m.range.end)) else {
                    return Lookup::Unknown;
                };
                let own = candidates
                    .iter()
                    .copied()
                    .filter(callable)
                    .filter(|s| s.container_id == symbol.id)
                    .max_by_key(|s| s.source_start_byte)
                    .map(|s| (s.source_start_byte, vec![s]));
                self.provided(m, own, depth, |v| match self.view(v, false, depth + 1) {
                    Some(v) => self.member(&v, candidates, depth + 1),
                    None => Lookup::Unknown,
                })
            }
        }
    }

    /// The local opens that hold code at `at`, nearest first.
    fn local_opens(&self, at: usize) -> Vec<&LocalOpen> {
        let Some(tree) = self.tree() else {
            return Vec::new();
        };
        let mut out: Vec<_> = (tree.local_opens.iter())
            .filter(|o| o.scope.contains(&at))
            .collect();
        out.sort_by_key(|o| std::cmp::Reverse(o.scope.start));
        out
    }

    /// The module a name binds in scope at code `at`. First each local open
    /// that holds the code, nearest first: one whose module provides the
    /// name binds it, one whose module the repository does not hold may.
    /// Then the latest item before the code that binds the name, in the
    /// file or in a declared structure that encloses the code. That is a
    /// module definition, or an `open` or `include` of a module that
    /// provides the name. A module that holds the code is not yet bound.
    /// An open of a module outside the repository is taken to provide
    /// nothing. No when nothing binds it.
    fn bound(&self, at: Range<usize>, name: &str, depth: usize) -> Lookup<View<'_>> {
        let Some(tree) = self.tree() else {
            return Lookup::No;
        };
        let mut unknown = false;
        for o in self.local_opens(at.start) {
            // A local module, pattern or parameter nearer than the open
            // may bind the name.
            if tree.rebound(name, o.scope.start, at.start) || tree.shielded(o.scope.start, at.start)
            {
                return Lookup::Unknown;
            }
            let opened = match &o.path {
                Some(path) => self.path(o.start..o.start, path, false, depth + 1),
                None => Lookup::Unknown,
            };
            match opened {
                Lookup::Found(v) if !self.external(&v) => match self.child(&v, name, depth + 1) {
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
        match self.bound_by_items(tree, at, name, depth) {
            Lookup::Found(_) if unknown => Lookup::Unknown,
            found => found,
        }
    }

    fn bound_by_items<'t>(
        &'t self,
        tree: &'t Modules,
        at: Range<usize>,
        name: &str,
        depth: usize,
    ) -> Lookup<View<'t>> {
        let enclosing = |owner: Option<usize>| {
            owner.is_none_or(|start| {
                tree.declared
                    .iter()
                    .any(|m| m.range.start == start && m.range.contains(&at.start))
            })
        };
        let declared = tree
            .declared
            .iter()
            .filter(|m| m.name == name && m.range.end <= at.start && enclosing(m.owner))
            .max_by_key(|m| m.range.start);
        let opens = tree.opens.iter().rev().filter(|o| {
            o.range.end <= at.start
                && o.scope > at.start
                && declared.is_none_or(|m| o.range.start > m.range.start)
        });
        let mut found = declared.map(|m| (m.range.end, View::Local(m)));
        // Over a module of the file, an open that may provide the name, a
        // module outside the repository included, makes it unknown. Without
        // one, the name stays another file's module, as an open whose
        // contents are unknown is taken to provide no module.
        for o in opens {
            let opened = match self.opened_module(o, depth) {
                Lookup::Found(v) if !self.external(&v) => v,
                Lookup::No => continue,
                _ if declared.is_some() => return Lookup::Unknown,
                _ => continue,
            };
            match self.child(&opened, name, depth + 1) {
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
            let end = if at.is_empty() { at.start + 1 } else { at.end };
            let named =
                (tree.names.iter()).any(|(n, r)| n == name && r.start < end && r.end > at.start);
            return if named { Lookup::Unknown } else { Lookup::No };
        };
        // A local module, a packed module pattern or a functor parameter
        // after the binding, in effect in the code, may bind
        // another module of that name.
        if tree.rebound(name, bound, at.start) {
            return Lookup::Unknown;
        }
        Lookup::Found(module)
    }

    /// The module an `open` or `include` item brings in: a plain path, or
    /// the structure of the functor it applies.
    fn opened_module(&self, o: &Open, depth: usize) -> Lookup<View<'_>> {
        match &o.path {
            Some(path) => self.path(o.range.start..o.range.start, path, o.applied, depth + 1),
            None => Lookup::Unknown,
        }
    }

    /// Whether a module is another file's that the repository does not hold.
    fn external(&self, view: &View<'_>) -> bool {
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
        match self.path(at..at, path, applied, 1) {
            Lookup::Found(v) if self.external(&v) => Lookup::Unknown,
            Lookup::Found(v) => self.member(&v, candidates, 0),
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
        let local = (tree.locals.iter())
            .filter(|(n, r)| n == name && r.contains(&site))
            .map(|(_, r)| r.start)
            .max();
        for o in self.local_opens(site) {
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
                    && (self.visible_at(s, at)
                        || s.source_end_byte <= at && self.in_enclosing(s, at))
            })
            .max_by_key(|s| s.source_start_byte);
        let after = visible.map_or(0, |s| s.source_start_byte);
        let opens = tree.opens.iter().rev();
        for o in opens.filter(|o| o.range.end <= at && o.scope > at && o.range.start >= after) {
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
        let m = cap.get(0).unwrap();
        let gap = &code[previous..m.start()];
        previous = m.end();
        if gap.contains('=') || gap.contains("->") {
            binder = false
        }
        let path = cap.get(1).unwrap().as_str().trim_end_matches('.');
        let name = cap.get(2).unwrap().as_str();
        if matches!(
            name,
            "let" | "and" | "fun" | "function" | "method" | "external" | "val"
        ) {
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
            .unwrap();
        let next = right
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap();
        let arg = right.starts_with("@@")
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
        let root_of = |s: &Symbol, module: &str| module.eq_ignore_ascii_case(root(&s.file_path));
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
                let Lookup::Found(view) = scope.path(site..site, path, false, 0) else {
                    continue;
                };
                let Lookup::Found(found) = scope.member(&view, candidates, 0) else {
                    continue;
                };
                let how = match view {
                    View::Local(_) => How::Local,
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

#[cfg(test)]
#[path = "ocaml_tests.rs"]
mod tests;
