//! The types, traits and `impl` blocks of a repository's Rust files, matched
//! across files: which declaration a path names, following imports and
//! re-exports, which methods a type or a trait bound gives, and which types
//! implement a trait. Built on first use, once per run; every answer that
//! could name more than one declaration is no answer.
use super::*;
use crate::syntax::rust_receivers::places::{Holder, Name, Origin, Site, Step, Ty, Value};
use crate::syntax::rust_receivers::{Facts, Root, TypeRef};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

/// A symbol, by its file's and its own position in the inventory.
pub(super) type At = (u32, u32);

/// Past this many implementations a call is left at the trait's method, as
/// interface calls of other languages are.
const FANOUT_CAP: usize = 8;
/// Supertraits one bound is followed through.
const MAX_TRAITS: usize = 256;
/// Modules one name is followed through.
const MAX_MODULES: usize = 64;
/// Parts of one type that are read: type arguments can multiply at each call.
const MAX_PARTS: usize = 256;
/// Bindings one receiver is followed through.
const MAX_BINDINGS: u32 = 16;

/// Traits without methods: a bound on one supplies no call.
const MARKERS: &[&str] = &[
    "Copy",
    "RefUnwindSafe",
    "Send",
    "Sized",
    "Sync",
    "Unpin",
    "UnwindSafe",
];

/// Method names of common standard traits. Beside a bound this repository
/// does not declare, a call of one of these may be that trait's.
const STANDARD_METHODS: &[&str] = &[
    "add",
    "as_any",
    "as_mut",
    "as_ref",
    "borrow",
    "borrow_mut",
    "by_ref",
    "bytes",
    "call",
    "chain",
    "clone",
    "clone_from",
    "cloned",
    "cmp",
    "collect",
    "count",
    "default",
    "deref",
    "deref_mut",
    "description",
    "div",
    "drop",
    "enumerate",
    "eq",
    "extend",
    "filter",
    "find",
    "finish",
    "flush",
    "fmt",
    "fold",
    "from",
    "from_str",
    "ge",
    "gt",
    "hash",
    "index",
    "index_mut",
    "into",
    "into_iter",
    "last",
    "le",
    "len",
    "lt",
    "map",
    "max",
    "min",
    "mul",
    "ne",
    "neg",
    "next",
    "next_back",
    "not",
    "nth",
    "partial_cmp",
    "poll",
    "provide",
    "read",
    "read_exact",
    "read_to_end",
    "read_to_string",
    "rem",
    "rev",
    "seek",
    "size_hint",
    "skip",
    "source",
    "sub",
    "sum",
    "take",
    "to_owned",
    "to_string",
    "try_from",
    "try_into",
    "type_id",
    "write",
    "write_all",
    "write_fmt",
    "write_str",
    "zip",
];

/// A trait a bound names, and its declaration in this repository, if any.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Bound {
    name: String,
    at: Option<At>,
}

/// A type as far as the repository tells.
#[derive(Clone, Debug)]
enum Val {
    Type(At, Vec<Val>),
    /// A named type this repository does not declare.
    Foreign(String),
    Bounds {
        traits: Vec<Bound>,
        param: Option<String>,
        dynamic: bool,
    },
    Held(Holder, Box<Val>),
    Unknown,
}

impl Val {
    /// The number of its parts, counted up to `limit`.
    fn parts(&self, limit: usize) -> usize {
        if limit == 0 {
            return 1;
        }
        match self {
            Val::Type(_, arguments) => {
                arguments
                    .iter()
                    .fold(1, |n, a| if n > limit { n } else { n + a.parts(limit - n) })
            }
            Val::Bounds { traits, .. } => 1 + traits.len(),
            Val::Held(_, held) => 1 + held.parts(limit - 1),
            Val::Foreign(_) | Val::Unknown => 1,
        }
    }

    fn within_limit(self) -> Val {
        if self.parts(MAX_PARTS) > MAX_PARTS {
            Val::Unknown
        } else {
            self
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Type(At),
    Foreign(String),
}

struct Trait {
    supers: Vec<Bound>,
    methods: HashMap<String, At>,
    /// The methods of `impl dyn Tr`, which a trait object answers first.
    inherent: HashMap<String, At>,
    impls: Vec<usize>,
    /// Whether an `impl<T> Tr for T` implements it for unnamed types.
    blanket: bool,
}

struct Impl {
    /// The trait, by position, or the name of one not declared here.
    of: Option<Result<usize, String>>,
    key: Option<Key>,
    /// The type parameter at each position of the implementing type.
    params: Vec<Option<String>>,
    methods: HashMap<String, At>,
}

#[derive(Default)]
struct Traits {
    all: Vec<Trait>,
    by_symbol: HashMap<At, usize>,
    impls: Vec<Impl>,
    by_type: HashMap<Key, Vec<usize>>,
    /// The `impl` of each method.
    owner: HashMap<At, usize>,
    /// The trait of each method a trait declares, by symbol id.
    declared: HashMap<String, usize>,
}

/// What a call through a trait reaches.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Reach {
    /// The trait's own method, or the one of its `impl dyn Tr`.
    pub method: At,
    /// The implementations, unless there are too many to name.
    pub implementations: Vec<At>,
}

/// How a receiver's type was found, for the relation's confidence.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Through {
    Own,
    Parameter,
    Local,
    Field,
    /// An element, an unwrapped value or a call's result.
    Result,
    Path,
}

/// What a call site calls.
#[derive(Debug, PartialEq)]
pub(super) enum Call {
    /// Nothing the declarations decide.
    Undecided,
    /// No declaration of this repository.
    Nothing,
    /// The one method of a known type, or a trait's default for it.
    Method {
        method: At,
        inherited: bool,
        through: Through,
    },
    Trait(Reach, Through),
}

/// What a type's `impl` blocks and traits give a method name.
enum Member {
    Missing,
    /// More than one declaration.
    Several,
    /// The method of an `impl`.
    Own(At),
    /// A trait's default method.
    Inherited(At),
}

impl Member {
    fn call(self, through: Through) -> Call {
        let (method, inherited) = match self {
            Member::Missing => return Call::Nothing,
            Member::Several => return Call::Undecided,
            Member::Own(method) => (method, false),
            Member::Inherited(method) => (method, true),
        };
        Call::Method {
            method,
            inherited,
            through,
        }
    }
}

#[derive(Default)]
struct Files {
    paths: HashMap<String, u32>,
    /// The crate and module path of each Rust file, when known.
    places: HashMap<u32, (String, Vec<String>)>,
    modules: HashMap<(String, Vec<String>), Vec<u32>>,
    types: HashMap<String, Vec<At>>,
    ids: HashMap<String, At>,
}

/// One run's answers.
#[derive(Default)]
pub(super) struct World {
    files: OnceCell<Files>,
    types: RefCell<HashMap<(u32, TypeRef), Option<At>>>,
    values: RefCell<HashMap<(u32, usize), Rc<Val>>>,
    traits: OnceCell<Traits>,
    reach: RefCell<HashMap<(Vec<Bound>, bool, String), Option<Reach>>>,
}

/// The world with what it reads: the inventory, the crates of its manifests
/// and the facts of a file by its path.
pub(super) struct Resolver<'r> {
    pub inv: &'r Inventory,
    pub registry: &'r modules::RustRegistry,
    pub world: &'r World,
    pub facts: &'r dyn Fn(&str) -> Option<Rc<Facts>>,
}

/// Whether a name was found once, or could mean several declarations.
type Found = Result<Option<At>, ()>;

impl<'r> Resolver<'r> {
    pub(super) fn symbol(&self, at: At) -> &'r Symbol {
        &self.inv.files[at.0 as usize].symbols[at.1 as usize]
    }

    fn path(&self, file: u32) -> &'r str {
        &self.inv.files[file as usize].path
    }

    fn files(&self) -> &'r Files {
        self.world.files.get_or_init(|| {
            let mut out = Files::default();
            for (i, f) in self.inv.files.iter().enumerate() {
                let i = i as u32;
                if f.language != "Rust" || f.skip {
                    continue;
                }
                out.paths.insert(f.path.clone(), i);
                if let Some(place) = self.registry.place(&f.path) {
                    out.modules.entry(place.clone()).or_default().push(i);
                    out.places.insert(i, place);
                }
                for (j, s) in f.symbols.iter().enumerate().filter(|(_, s)| is_type(s)) {
                    let name = s.name.strip_prefix("r#").unwrap_or(&s.name);
                    let at = (i, j as u32);
                    out.types.entry(name.to_owned()).or_default().push(at);
                    out.ids.insert(s.id.as_str().to_owned(), at);
                }
            }
            out
        })
    }

    pub(super) fn file(&self, path: &str) -> Option<u32> {
        self.files().paths.get(path).copied()
    }

    fn krate(&self, file: u32, root: &Root) -> Option<String> {
        match root {
            Root::Own => self.files().places.get(&file).map(|p| p.0.clone()),
            Root::Crate(head) => self.registry.crate_named(self.path(file), head),
        }
    }

    /// The type symbol a path written in `file` names. A type of another
    /// file is found by its crate and module path, through the imports of
    /// the modules on the way, or else, for a path that names that module,
    /// as the one Rust type of that name outside `file`; when several
    /// remain, none. A path into a crate this repository does not declare
    /// names nothing.
    pub(super) fn type_symbol(&self, file: u32, ty: &TypeRef) -> Option<At> {
        let key = (file, ty.clone());
        if let Some(found) = self.world.types.borrow().get(&key) {
            return *found;
        }
        let found = self.follow(file, ty, &mut HashSet::new()).ok().flatten();
        self.world.types.borrow_mut().insert(key, found);
        found
    }

    fn follow(
        &self,
        file: u32,
        ty: &TypeRef,
        seen: &mut HashSet<(String, Vec<String>, String)>,
    ) -> Found {
        fn one(mut found: impl Iterator<Item = At>) -> Found {
            match (found.next(), found.next()) {
                (Some(_), Some(_)) => Err(()),
                (found, _) => Ok(found),
            }
        }
        let types = &self.files().types;
        let named = |name: &str| types.get(name).into_iter().flatten().copied();
        match ty {
            TypeRef::Here { name, end } => {
                one(named(name).filter(|&s| s.0 == file && self.symbol(s).source_end_byte == *end))
            }
            TypeRef::Elsewhere {
                name,
                module: (root, path),
                exact,
            } => {
                let Some(krate) = self.krate(file, root) else {
                    return Ok(None);
                };
                let found = self.supplied(&krate, path, name, seen)?;
                if found.is_some() || *exact {
                    return Ok(found);
                }
                // Declared under a path attribute or by a macro: the one
                // Rust type of that name outside this file, within the
                // named crate for a path into another package, which may
                // re-export a dependency's namesake.
                one(named(name).filter(|&s| {
                    s.0 != file
                        && (*root == Root::Own
                            || self.files().places.get(&s.0).is_some_and(|p| p.0 == krate))
                }))
            }
            TypeRef::Among { name, modules } => {
                let modules = modules
                    .iter()
                    .filter_map(|(root, path)| Some((self.krate(file, root)?, path)));
                self.among(modules, name, seen)
            }
        }
    }

    // The one type several glob-imported modules supply under a name.
    fn among<'p>(
        &self,
        modules: impl Iterator<Item = (String, &'p Vec<String>)>,
        name: &str,
        seen: &mut HashSet<(String, Vec<String>, String)>,
    ) -> Found {
        let mut found = None;
        for (krate, path) in modules {
            match (found, self.supplied(&krate, path, name, seen)?) {
                (Some(a), Some(b)) if a != b => return Err(()),
                (None, next) => found = next,
                _ => {}
            }
        }
        Ok(found)
    }

    // The type module `path` of `krate` declares or imports under `name`.
    fn supplied(
        &self,
        krate: &str,
        path: &[String],
        name: &str,
        seen: &mut HashSet<(String, Vec<String>, String)>,
    ) -> Found {
        if seen.len() >= MAX_MODULES {
            return Err(());
        }
        if !seen.insert((krate.to_owned(), path.to_vec(), name.to_owned())) {
            return Ok(None);
        }
        let files = self.files();
        // Only a file whose module the path leads through is parsed.
        let mut declared = files
            .types
            .get(name)
            .into_iter()
            .flatten()
            .filter(|s| {
                files.places.get(&s.0).is_some_and(|(k, module)| {
                    k == krate
                        && path.starts_with(module)
                        && (self.facts)(self.path(s.0)).is_some_and(|facts| {
                            facts
                                .inline_path(self.symbol(**s).source_end_byte)
                                .is_some_and(|inline| path[module.len()..] == *inline)
                        })
                })
            })
            .copied();
        match (declared.next(), declared.next()) {
            (Some(_), Some(_)) => return Err(()),
            (Some(ty), None) => return Ok(Some(ty)),
            _ => {}
        }
        let holder = (0..=path.len()).rev().find_map(|n| {
            let at = files.modules.get(&(krate.to_owned(), path[..n].to_vec()))?;
            Some((at, &path[n..]))
        });
        let Some((holders, inline)) = holder else {
            return Ok(None);
        };
        let mut found = None;
        for &file in holders {
            let Some(facts) = (self.facts)(self.path(file)) else {
                continue;
            };
            let Some(imports) = facts.imports(inline) else {
                continue;
            };
            let next = match imports.names.get(name) {
                Some(ty) => self.follow(file, ty, seen)?,
                None => {
                    let modules = imports
                        .globs
                        .iter()
                        .filter_map(|(root, path)| Some((self.krate(file, root)?, path)));
                    self.among(modules, name, seen)?
                }
            };
            match (found, next) {
                (Some(a), Some(b)) if a != b => return Err(()),
                (None, next) => found = next,
                _ => {}
            }
        }
        Ok(found)
    }

    fn bound(&self, file: u32, name: &Name) -> Bound {
        let at = name.ty.as_ref().and_then(|ty| self.type_symbol(file, ty));
        Bound {
            name: name.name.clone(),
            at: at.filter(|&at| self.symbol(at).kind == "trait"),
        }
    }

    fn value(&self, file: u32, facts: &Facts, index: usize) -> Rc<Val> {
        if let Some(found) = self.world.values.borrow().get(&(file, index)) {
            return found.clone();
        }
        let found = Rc::new(self.read(file, facts.places.ty(index)).within_limit());
        let mut values = self.world.values.borrow_mut();
        values.insert((file, index), found.clone());
        found
    }

    fn read(&self, file: u32, ty: &Ty) -> Val {
        match ty {
            Ty::Named(name, arguments) => {
                let at = name.ty.as_ref().and_then(|ty| self.type_symbol(file, ty));
                match at {
                    Some(at) if self.symbol(at).kind == "trait" => Val::Bounds {
                        traits: vec![Bound {
                            name: name.name.clone(),
                            at: Some(at),
                        }],
                        param: None,
                        dynamic: false,
                    },
                    Some(at) => {
                        let arguments = arguments.iter().map(|a| self.read(file, a));
                        Val::Type(at, arguments.collect())
                    }
                    None => Val::Foreign(name.name.clone()),
                }
            }
            Ty::Bounds {
                traits,
                param,
                dynamic,
            } => Val::Bounds {
                traits: traits.iter().map(|t| self.bound(file, t)).collect(),
                param: param.clone(),
                dynamic: *dynamic,
            },
            Ty::Held(holder, _, held) => Val::Held(*holder, Box::new(self.read(file, held))),
            Ty::Unknown => Val::Unknown,
        }
    }

    fn traits(&self) -> &'r Traits {
        self.world.traits.get_or_init(|| {
            let mut out = Traits::default();
            let mut files = Vec::new();
            for (i, f) in self.inv.files.iter().enumerate() {
                if f.language != "Rust" || f.skip {
                    continue;
                }
                let Some(facts) = (self.facts)(&f.path) else {
                    continue;
                };
                if facts.places.traits.is_empty() && facts.places.impls.is_empty() {
                    continue;
                }
                let i = i as u32;
                let mut ends = HashMap::new();
                for (j, s) in f.symbols.iter().enumerate() {
                    if matches!(s.kind.as_str(), "method" | "function") || s.kind == "trait" {
                        ends.insert((s.source_end_byte, s.name.as_str()), (i, j as u32));
                    }
                }
                let traits = f
                    .symbols
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.kind == "trait");
                let by_end: HashMap<_, _> = traits
                    .map(|(j, s)| (s.source_end_byte, (i, j as u32)))
                    .collect();
                for t in &facts.places.traits {
                    let Some(&at) = by_end.get(&t.end) else {
                        continue;
                    };
                    let methods = members(&t.methods, &ends);
                    for &m in methods.values() {
                        let id = self.symbol(m).id.as_str().to_owned();
                        out.declared.insert(id, out.all.len());
                    }
                    out.by_symbol.insert(at, out.all.len());
                    out.all.push(Trait {
                        supers: t.supers.iter().map(|s| self.bound(i, s)).collect(),
                        methods,
                        inherent: HashMap::new(),
                        impls: Vec::new(),
                        blanket: false,
                    });
                }
                files.push((i, facts, ends));
            }
            for (i, facts, ends) in files {
                for im in &facts.places.impls {
                    let of = im.of.as_ref().map(|name| {
                        let bound = self.bound(i, name);
                        let at = bound.at.and_then(|at| out.by_symbol.get(&at).copied());
                        at.ok_or(bound.name)
                    });
                    let methods = members(&im.methods, &ends);
                    let ty = self.value(i, &facts, im.ty);
                    // A name the file neither declares nor imports by name,
                    // as in one that `include!`s the declaration: the type
                    // its methods were given by name.
                    let unnamed =
                        |ty: &TypeRef| !matches!(ty, TypeRef::Elsewhere { exact: false, .. });
                    let named = match (&*ty, facts.places.ty(im.ty)) {
                        (Val::Foreign(_), Ty::Named(name, _))
                            if name.ty.as_ref().is_none_or(unnamed) =>
                        {
                            methods
                                .values()
                                .next()
                                .and_then(|&m| self.files().ids.get(&*self.symbol(m).container_id))
                                .copied()
                        }
                        _ => None,
                    };
                    let mut params = Vec::new();
                    let key = match &*ty {
                        Val::Foreign(name) => Some(match named {
                            Some(at) => Key::Type(at),
                            None => Key::Foreign(name.clone()),
                        }),
                        Val::Type(at, arguments) => {
                            params.extend(arguments.iter().map(|a| match a {
                                Val::Bounds { param, .. } => param.clone(),
                                _ => None,
                            }));
                            Some(Key::Type(*at))
                        }
                        // `impl<T: X> Tr for T` and `for &T`.
                        Val::Bounds { param: Some(_), .. } => {
                            if let Some(Ok(of)) = of {
                                out.all[of].blanket = true;
                            }
                            continue;
                        }
                        Val::Bounds { traits, .. } if of.is_none() => {
                            let first = traits.first().and_then(|t| t.at);
                            if let Some(&t) = first.and_then(|at| out.by_symbol.get(&at)) {
                                out.all[t].inherent.extend(methods);
                            }
                            continue;
                        }
                        _ => None,
                    };
                    let index = out.impls.len();
                    for &m in methods.values() {
                        out.owner.insert(m, index);
                    }
                    if let Some(Ok(of)) = of {
                        out.all[of].impls.push(index);
                    }
                    if let Some(key) = &key {
                        out.by_type.entry(key.clone()).or_default().push(index);
                    }
                    out.impls.push(Impl {
                        of,
                        key,
                        params,
                        methods,
                    });
                }
            }
            out
        })
    }

    /// The method `name` of a type: its own before one of the traits it
    /// implements, before the one default method those traits give it.
    fn type_method(&self, ty: At, name: &str) -> Member {
        let traits = self.traits();
        let Some(impls) = traits.by_type.get(&Key::Type(ty)) else {
            return Member::Missing;
        };
        let impls = || impls.iter().map(|&i| &traits.impls[i]);
        let own = impls()
            .filter(|i| i.of.is_none())
            .find_map(|i| i.methods.get(name));
        if let Some(&own) = own {
            return Member::Own(own);
        }
        let mut given = impls()
            .filter(|i| i.of.is_some())
            .filter_map(|i| i.methods.get(name));
        if let Some(&method) = given.next() {
            // Two traits of one method name, or one trait implemented for
            // several arguments: the scope or the arguments decide.
            return match given.next() {
                Some(_) => Member::Several,
                None => Member::Own(method),
            };
        }
        let mut defaults: Vec<At> = impls()
            .filter_map(|i| i.of.as_ref()?.as_ref().ok())
            .filter_map(|&t| traits.all[t].methods.get(name).copied())
            .collect();
        defaults.sort_unstable();
        defaults.dedup();
        match defaults[..] {
            [only] if !self.symbol(only).bodyless => Member::Inherited(only),
            [] | [_] => Member::Missing,
            _ => Member::Several,
        }
    }

    /// What a call of `name` on a value known only by its trait bounds
    /// reaches. Exactly one trait of this repository among the bounds and
    /// their supertraits must declare it, and no other bound may be the one
    /// that supplies a standard method.
    fn reach(&self, bounds: &[Bound], dynamic: bool, name: &str) -> Option<Reach> {
        let key = (bounds.to_vec(), dynamic, name.to_owned());
        if let Some(found) = self.world.reach.borrow().get(&key) {
            return found.clone();
        }
        let found = self.find_reach(bounds, dynamic, name);
        self.world.reach.borrow_mut().insert(key, found.clone());
        found
    }

    fn find_reach(&self, bounds: &[Bound], dynamic: bool, name: &str) -> Option<Reach> {
        let traits = self.traits();
        let position = |b: &Bound| traits.by_symbol.get(&b.at?).copied();
        if dynamic {
            let inherent = bounds.first().and_then(position);
            if let Some(&method) = inherent.and_then(|t| traits.all[t].inherent.get(name)) {
                return Some(Reach {
                    method,
                    implementations: Vec::new(),
                });
            }
        }
        let mut outside = false;
        let mut seen = HashSet::new();
        let mut declaring = Vec::new();
        let mut stack: Vec<&Bound> = bounds.iter().collect();
        while let Some(bound) = stack.pop() {
            let Some(t) = position(bound) else {
                outside |= !MARKERS.contains(&bound.name.as_str());
                continue;
            };
            if !seen.insert(t) {
                continue;
            }
            if seen.len() > MAX_TRAITS {
                return None;
            }
            if let Some(&method) = traits.all[t].methods.get(name) {
                declaring.push((t, method));
            }
            stack.extend(&traits.all[t].supers);
        }
        let [(of, method)] = declaring[..] else {
            return None;
        };
        if outside && STANDARD_METHODS.contains(&name) {
            return None;
        }
        // A type must implement every bound, where the repository shows who
        // does.
        let required: Vec<usize> = bounds
            .iter()
            .filter_map(position)
            .filter(|&t| t != of && !traits.all[t].blanket && !traits.all[t].impls.is_empty())
            .collect();
        let implements = |key: &Option<Key>| {
            let Some(impls) = key.as_ref().and_then(|k| traits.by_type.get(k)) else {
                return required.is_empty();
            };
            required
                .iter()
                .all(|&t| impls.iter().any(|&i| traits.impls[i].of == Some(Ok(t))))
        };
        let mut implementations = Vec::new();
        for i in traits.all[of].impls.iter().map(|&i| &traits.impls[i]) {
            if let Some(&m) = i.methods.get(name).filter(|_| implements(&i.key)) {
                implementations.push(m);
                if implementations.len() > FANOUT_CAP {
                    implementations.clear();
                    break;
                }
            }
        }
        implementations.sort_by(|&a, &b| self.symbol(a).id.cmp(&self.symbol(b).id));
        Some(Reach {
            method,
            implementations,
        })
    }

    /// The implementations of a trait's method, by its id: none for any
    /// other method.
    pub(super) fn implementations(&self, id: &str) -> Vec<At> {
        let traits = self.traits();
        let Some(&t) = traits.declared.get(id) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for i in traits.all[t].impls.iter().map(|&i| &traits.impls[i]) {
            let method = i.methods.iter().find(|(name, _)| {
                let own = traits.all[t].methods.get(*name);
                own.is_some_and(|&m| self.symbol(m).id.as_str() == id)
            });
            if let Some((_, &m)) = method {
                found.push(m);
                if found.len() > FANOUT_CAP {
                    return Vec::new();
                }
            }
        }
        found
    }

    // The methods by which a type implements the trait method of `reach`.
    fn implemented(&self, ty: At, reach: &Reach, name: &str) -> Vec<At> {
        let traits = self.traits();
        let of = traits.declared.get(self.symbol(reach.method).id.as_str());
        let impls = traits.by_type.get(&Key::Type(ty)).into_iter().flatten();
        impls
            .map(|&i| &traits.impls[i])
            .filter(|i| matches!((&i.of, of), (Some(Ok(a)), Some(b)) if a == b))
            .filter_map(|i| i.methods.get(name).copied())
            .take(FANOUT_CAP)
            .collect()
    }

    /// The default method a trait gives the type with this symbol id.
    pub(super) fn default_method(&self, id: &str, name: &str) -> Option<At> {
        let &ty = self.files().ids.get(id)?;
        match self.type_method(ty, name) {
            Member::Inherited(method) => Some(method),
            _ => None,
        }
    }

    /// What the method call or path call at a site reaches.
    pub(super) fn call(&self, file: u32, facts: &Facts, site: &Site) -> Call {
        let Some((ty, mut through)) = self.evaluate(file, facts, &site.value, 0) else {
            return Call::Undecided;
        };
        if site.own {
            through = Through::Own;
        } else if through == Through::Local && site.parameter {
            through = Through::Parameter;
        }
        if site.path {
            return self.path_call(file, facts, site, ty);
        }
        let mut ty = ty;
        let mut pointed = false;
        while let Val::Held(Holder::Pointer, held) = ty {
            pointed = true;
            ty = *held;
        }
        let own = pointed && full_calls::rust_pointer_method(&site.name);
        match ty {
            // The pointer answers it.
            Val::Bounds { .. } if own => Call::Nothing,
            Val::Bounds {
                traits, dynamic, ..
            } => self
                .reach(&traits, dynamic, &site.name)
                .map_or(Call::Nothing, |reach| Call::Trait(reach, through)),
            // A concrete type at the end of other calls is left to the
            // passes that read those.
            Val::Type(..) if through == Through::Result => Call::Undecided,
            Val::Type(..) if own => Call::Nothing,
            Val::Type(at, _) => self.type_method(at, &site.name).call(through),
            _ => Call::Undecided,
        }
    }

    // `T::make()`, `Tr::load(x)` and `Self::load()`.
    fn path_call(&self, file: u32, facts: &Facts, site: &Site, ty: Val) -> Call {
        match ty {
            Val::Bounds {
                traits,
                param,
                dynamic,
            } => {
                if param.is_none() && !dynamic {
                    // `Tr::load(x)` calls the implementation of a known x.
                    let argument = site
                        .argument
                        .as_ref()
                        .and_then(|a| self.evaluate(file, facts, a, 0));
                    let mut argument = argument.map(|a| a.0);
                    while let Some(Val::Held(Holder::Pointer, held)) = argument {
                        argument = Some(*held);
                    }
                    match argument {
                        // The trait's method, run as the type's own.
                        Some(Val::Type(at, _)) => {
                            let reach = self.reach(&traits, false, &site.name);
                            return reach.map_or(Call::Undecided, |mut reach| {
                                reach.implementations = self.implemented(at, &reach, &site.name);
                                Call::Trait(reach, Through::Path)
                            });
                        }
                        Some(Val::Foreign(_) | Val::Held(..)) => return Call::Undecided,
                        _ => {}
                    }
                }
                match self.reach(&traits, dynamic, &site.name) {
                    Some(reach) => Call::Trait(reach, Through::Path),
                    None if param.is_some_and(|p| p != "Self") => Call::Nothing,
                    None => Call::Undecided,
                }
            }
            // The passes that read a path bind a type's own function.
            Val::Type(at, _) => match self.type_method(at, &site.name) {
                member @ Member::Inherited(_) => member.call(Through::Path),
                _ => Call::Undecided,
            },
            _ => Call::Undecided,
        }
    }

    fn evaluate(
        &self,
        file: u32,
        facts: &Facts,
        value: &Value,
        depth: u32,
    ) -> Option<(Val, Through)> {
        if depth > MAX_BINDINGS {
            return None;
        }
        let (mut ty, mut through) = match facts.places.origin(value)? {
            Origin::Type(index) => ((*self.value(file, facts, index)).clone(), Through::Local),
            Origin::Value(value) => self.evaluate(file, facts, value, depth + 1)?,
        };
        for step in &value.steps {
            let (next, result) = self.step(ty, step)?;
            ty = next;
            through = match (result, through) {
                (true, _) | (_, Through::Result) => Through::Result,
                _ => Through::Field,
            };
        }
        Some((ty, through))
    }

    // One step from a value, and whether more than a field was read.
    fn step(&self, mut ty: Val, step: &Step) -> Option<(Val, bool)> {
        if let Step::Call(name) = step {
            return Some((self.returned(ty, name)?, true));
        }
        while let Val::Held(Holder::Pointer, held) = ty {
            ty = *held;
        }
        match (step, ty) {
            (Step::Field(name), Val::Type(at, arguments)) => {
                let facts = (self.facts)(self.path(at.0))?;
                let end = self.symbol(at).source_end_byte;
                let (field, params) = facts.places.field(end, name)?;
                let given = params.iter().cloned().zip(arguments).collect();
                let field = self.value(at.0, &facts, field);
                Some((substitute(&field, &given).within_limit(), false))
            }
            (Step::Element, Val::Held(Holder::Many, held))
            | (Step::Unwrap, Val::Held(Holder::Maybe, held)) => Some((*held, true)),
            _ => None,
        }
    }

    // The type of the result of calling `name` on a value.
    fn returned(&self, mut ty: Val, name: &str) -> Option<Val> {
        const SAME: &[&str] = &[
            "as_deref",
            "as_deref_mut",
            "as_mut",
            "as_ref",
            "clone",
            "cloned",
            "take",
        ];
        while let Val::Held(Holder::Pointer, held) = ty {
            if SAME.contains(&name) {
                return Some(Val::Held(Holder::Pointer, held));
            }
            ty = *held;
        }
        let traits = self.traits();
        let (method, given) = match &ty {
            Val::Held(holder, held) => {
                let held = || (**held).clone();
                let some = |v| Some(Val::Held(Holder::Maybe, Box::new(v)));
                return match (holder, name) {
                    (Holder::Maybe | Holder::Many, _) if SAME.contains(&name) => Some(ty),
                    (Holder::Maybe, "expect" | "unwrap" | "unwrap_or" | "unwrap_or_else") => {
                        Some(held())
                    }
                    (Holder::Maybe, "ok" | "ok_or" | "ok_or_else") => Some(ty),
                    (Holder::Many, "drain" | "into_iter" | "iter" | "iter_mut" | "rev") => Some(ty),
                    (
                        Holder::Many,
                        "first" | "first_mut" | "get" | "get_mut" | "last" | "last_mut" | "next"
                        | "pop" | "pop_back" | "pop_front",
                    ) => some(held()),
                    (Holder::Many, "remove" | "swap_remove") => Some(held()),
                    (Holder::Cell, "borrow" | "borrow_mut" | "get_mut" | "into_inner") => {
                        Some(held())
                    }
                    (Holder::Lock, "lock" | "read" | "write") => some(held()),
                    _ => None,
                };
            }
            Val::Type(at, arguments) => {
                let (Member::Own(method) | Member::Inherited(method)) = self.type_method(*at, name)
                else {
                    return None;
                };
                let params = traits
                    .owner
                    .get(&method)
                    .map(|&i| traits.impls[i].params.as_slice())
                    .unwrap_or_default();
                let given = params.iter().cloned().zip(arguments.iter().cloned());
                let given = given.filter_map(|(p, a)| Some((p?, a))).collect();
                (method, given)
            }
            Val::Bounds {
                traits, dynamic, ..
            } => (
                self.reach(traits, *dynamic, name)?.method,
                HashMap::<String, Val>::new(),
            ),
            _ => return None,
        };
        let mut given = given;
        given.insert("Self".to_owned(), ty.clone());
        let facts = (self.facts)(self.path(method.0))?;
        let result = facts.places.returned(self.symbol(method).source_end_byte)?;
        Some(substitute(&self.value(method.0, &facts, result), &given).within_limit())
    }
}

// Each type parameter replaced by the type given for it. One that is itself
// a parameter, or unknown, keeps the bounds of both.
fn substitute(ty: &Val, given: &HashMap<String, Val>) -> Val {
    match ty {
        Val::Bounds {
            traits,
            param: Some(param),
            dynamic,
        } => match given.get(param) {
            Some(Val::Bounds {
                traits: more,
                param,
                dynamic,
            }) => {
                let mut all = more.clone();
                all.extend(traits.iter().filter(|t| !more.contains(t)).cloned());
                Val::Bounds {
                    traits: all,
                    param: param.clone(),
                    dynamic: *dynamic,
                }
            }
            None | Some(Val::Unknown) => Val::Bounds {
                traits: traits.clone(),
                param: Some(param.clone()),
                dynamic: *dynamic,
            },
            Some(other) => other.clone(),
        },
        Val::Type(at, arguments) => Val::Type(
            *at,
            arguments.iter().map(|a| substitute(a, given)).collect(),
        ),
        Val::Held(holder, held) => Val::Held(*holder, Box::new(substitute(held, given))),
        other => other.clone(),
    }
}

// The symbols of the function items a trait or `impl` declares.
fn members(declared: &[(String, usize)], ends: &HashMap<(usize, &str), At>) -> HashMap<String, At> {
    let mut out = HashMap::new();
    for (name, end) in declared {
        if let Some(&at) = ends.get(&(*end, name.as_str())) {
            out.entry(name.clone()).or_insert(at);
        }
    }
    out
}

/// The declaration of the type each `impl` names, for methods whose type
/// name more than one Rust declaration has: `methods` are their positions.
/// The type is the one the path resolves to from the file of the `impl`; a
/// path that names no one declaration gives none.
pub(crate) fn owners(inv: &Inventory, methods: &[(usize, usize)]) -> HashMap<(usize, usize), At> {
    let registry = modules::RustRegistry::new(inv);
    let world = World::default();
    let cache = RefCell::new(HashMap::<String, Option<Rc<Facts>>>::new());
    let files: HashMap<&str, &File> = inv
        .files
        .iter()
        .filter(|f| f.language == "Rust")
        .map(|f| (f.path.as_str(), f))
        .collect();
    let facts = |path: &str| {
        if let Some(found) = cache.borrow().get(path) {
            return found.clone();
        }
        let found = files.get(path).and_then(|f| {
            let source = String::from_utf8_lossy(&f.content);
            let module = registry.place(path).map(|(_, module)| module);
            let workspace = |head: &str| registry.declares_crate(path, head);
            // A file that cannot be parsed in time is reported by the call
            // passes, which read the same facts.
            crate::syntax::rust_receivers::facts(
                f,
                &source,
                inv.scope_timeout.as_ref(),
                module,
                &workspace,
            )
            .ok()
            .map(Rc::new)
        });
        cache.borrow_mut().insert(path.to_owned(), found.clone());
        found
    };
    let resolver = Resolver {
        inv,
        registry: &registry,
        world: &world,
        facts: &facts,
    };
    let mut out = HashMap::new();
    let mut last: Option<(usize, HashMap<(usize, String), At>)> = None;
    for &(fi, si) in methods {
        if last.as_ref().is_none_or(|(file, _)| *file != fi) {
            let mut found = HashMap::new();
            if let Some(facts) = facts(&inv.files[fi].path) {
                for im in &facts.places.impls {
                    let Ty::Named(name, _) = facts.places.ty(im.ty) else {
                        continue;
                    };
                    let Some(ty) = &name.ty else { continue };
                    if let Some(at) = resolver.type_symbol(fi as u32, ty) {
                        for (method, end) in &im.methods {
                            found.insert((*end, method.clone()), at);
                        }
                    }
                }
            }
            last = Some((fi, found));
        }
        let s = &inv.files[fi].symbols[si];
        if let Some((_, found)) = &last {
            if let Some(&at) = found.get(&(s.source_end_byte, s.name.clone())) {
                out.insert((fi, si), at);
            }
        }
    }
    out
}
