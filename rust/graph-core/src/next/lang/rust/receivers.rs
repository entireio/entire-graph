//! Rust method calls on a value built in the same expression, read from the
//! syntax tree: a struct literal (`Foo {}.bar()`) or an associated call
//! (`Foo::new().bar()`), seen through parentheses and references
//! (`(&Foo::new()).bar()`), also among the tokens of the arguments of a
//! standard macro that evaluates them (`println!`, `assert_eq!`, ...).
//! `Self` names the type of the enclosing `impl`;
//! inside a trait, or in a function item nested in a body, it names nothing
//! the tree can tell. The declared return type of every function item is
//! read here too, so an associated call's result has the type its
//! declaration names.
//!
//! A type written as a path resolves through the whole path from the scope
//! where it is written: the blocks and inline modules of the file, `self::`,
//! `super::`, `crate::` and the `use` declarations in scope. A path that
//! leaves the file names a module of the crate by its path when the file's
//! own module path is known, and a first segment that names nothing in the
//! file may name another crate; the caller decides which crates and modules
//! those are. Only names, module paths and byte ranges leave the tree.
//!
//! Nothing here recurses over the depth of the input: every walk keeps its
//! own stack, and nodes nested deeper than `LIMIT` are not read.
use super::*;
#[path = "field_paths.rs"]
mod field_paths;
#[path = "places.rs"]
pub(crate) mod places;
use places::PendingBare;
#[path = "pointer_extensions.rs"]
mod pointer_extensions;
#[path = "trait_flows.rs"]
pub(crate) mod trait_flows;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Standard macros whose arguments are expressions that run where the macro
/// is invoked; for `matches!`, its scrutinee and its guard. An invocation
/// names the standard macro when it is called bare, the file neither
/// defines nor imports a macro of that name and no `macro_rules!` of the
/// repository declares it, or through `std`, `core` or `alloc` when the
/// file declares no module of that name (`::std::` always).
const EVALUATING_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "matches",
    "panic",
    "print",
    "println",
    "todo",
    "try",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Standard macros whose arguments are never evaluated as calls: they are
/// turned into text, read from the build environment or the file system,
/// or checked at compile time.
const UNEVALUATED_MACROS: &[&str] = &[
    "cfg",
    "column",
    "compile_error",
    "concat",
    "concat_idents",
    "env",
    "file",
    "include",
    "include_bytes",
    "include_str",
    "line",
    "log_syntax",
    "module_path",
    "option_env",
    "stringify",
    "trace_macros",
];

/// The crates whose macros the two standard tables name, for a qualified
/// invocation such as `std::println!`.
const STANDARD_CRATES: &[&str] = &["std", "core", "alloc"];

/// How the receiver is built.
#[derive(Debug, PartialEq)]
pub(crate) enum Built {
    /// A struct literal of the type: the receiver is that type.
    Literal,
    /// An indexed tuple-struct field read directly through self.
    TupleField(usize),
    /// A call of the type's associated function of this name: the receiver
    /// is whatever that function returns.
    Call(String),
    /// The same call unwrapped by `?`: the receiver is the type its
    /// declared `Result` or `Option` holds.
    Tried(String),
}

/// The crate a path that leaves the file starts from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Root {
    /// The crate of the file, `crate::`.
    Own,
    /// A first segment that names nothing declared or imported in the file:
    /// another crate by that name, if any.
    Crate(String),
}

/// A type a path names, as far as the file it is written in can tell.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TypeRef {
    /// Declared in this file under `name`; its declaration ends at `end`.
    Here { name: String, end: usize },
    /// Declared in another file under `name`. `module` is the crate and the
    /// module path from its root. `exact` when only a type at that path
    /// will do: the name came through a glob import, which a namesake
    /// elsewhere, from another crate or the prelude, could also have
    /// supplied.
    Elsewhere {
        name: String,
        module: (Root, Vec<String>),
        exact: bool,
    },
    /// Supplied by one of several glob imports from other files.
    Among {
        name: String,
        modules: Vec<(Root, Vec<String>)>,
    },
}

/// The type a receiver's path names.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Owner {
    /// A type, as far as the file can tell.
    Type(TypeRef),
    /// A type parameter or its associated type: never the type of this
    /// repository that shares its name.
    Parameter,
    /// Nothing the tree can tell: an alias, a name two declarations or
    /// globs may supply, the prelude, or a path past the bounds.
    Unknown,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Chain {
    /// The name of the called method.
    pub method: Range<usize>,
    /// A directly spelled associated call in an evaluated macro argument.
    /// Its token tree has no call_expression node for the ordinary walker.
    pub factory: Option<Range<usize>>,
    /// A single ordinary Rust string literal, with no coercion or expression.
    pub string_argument: bool,
    /// The method's name as the tree reads it.
    pub name: String,
    /// The receiver and method name, `Foo::new().bar`, for evidence.
    pub call: Range<usize>,
    /// The type the receiver is built from. For `Self`, the type of the
    /// enclosing `impl`.
    pub ty: Owner,
    pub built: Built,
    /// The innermost function item around the call.
    pub function: Option<Range<usize>>,
}

/// A `let` initializer that builds its value as a chain's receiver is built:
/// `let x = Foo::new();`, `let x = Foo::open()?;` (or with `.unwrap()` or
/// `.expect(..)`) or `let x = Foo {};`.
#[derive(Debug, PartialEq)]
pub(crate) struct Bound {
    /// The type the value is built from, resolved as a chain's is.
    pub ty: Owner,
    pub built: Built,
}

/// The type a function item declares it returns. A reference, `Box`, `Rc`,
/// `Arc` and `Pin` return the type they hold, nested too: a method call
/// sees through them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Returns {
    /// `Self` (or `&Self`, `Arc<Self>`, ...): the type of the enclosing
    /// `impl`.
    SelfType,
    /// A declared type, read through references, smart pointers and
    /// generic arguments: `crate::m::Foo`, `&Foo`, `Box<Foo>` or `Foo<T>`.
    /// `Self::Item` is the type the enclosing `impl` declares for `Item`.
    Named(TypeRef),
    /// `Result<T, E>` or `Option<T>`, the prelude's or under a path or
    /// alias of that name in another crate:
    /// what `T` is once `?`, `.unwrap()` or `.expect(..)` unwraps the value,
    /// and nothing before. `?`
    /// unwraps only those two of the types it applies to that are spelled
    /// so, and an alias such as `io::Result<T>` keeps `T` first.
    Tried(Box<Returns>),
    /// Certainly no type of this repository: no return type, a unit,
    /// primitive, tuple, array, slice, raw pointer, function or never
    /// type, a type parameter or its associated type such as `T::Output`,
    /// or the future an `async fn` returns.
    Outside,
    /// A return type the tree cannot tell: `impl Trait`, `dyn Trait`, a
    /// type alias, a generic type other than the smart pointers, a smart
    /// pointer, `Result` or `Option` whose name the scope may resolve to a
    /// type or alias of this repository, an associated type the enclosing
    /// `impl` does not declare, a qualified
    /// `<T as Trait>` path, or a path that names more than one type.
    Unknown,
}

/// A qualified call with an explicit type, including Self and type aliases
/// resolved by the lexical scope. Macro token trees are handled separately.
#[derive(Debug)]
pub(crate) struct Associated {
    pub via_bound: bool,
    pub start: usize,
    pub site: Range<usize>,
    pub name: String,
    pub owner: TypeRef,
    pub function_end: Option<usize>,
}

/// The chained calls and the function items' return types of one Rust file.
#[derive(Debug, Default)]
pub(crate) struct Facts {
    pub extensions: pointer_extensions::Extensions,
    pub flows: trait_flows::Flows,
    /// Ordered by the method name's offset.
    pub chains: Vec<Chain>,
    pub associated: Vec<Associated>,
    /// Call names bound to parameters, generic type paths or explicit standard library paths.
    pub nonlocal_calls: Vec<usize>,
    /// Parsed bare function names, including calls with explicit type arguments.
    pub bare_calls: Vec<Range<usize>>,
    pub generic_paths: Vec<(Range<usize>, Range<usize>)>,
    /// End offsets match symbol spans even when attributes precede the item.
    pub generic_functions: Vec<usize>,
    /// Named field types keyed by the end of their declaration. Paths
    /// are resolved in the declaring module, including local use aliases.
    pub fields: Vec<(usize, TypeRef)>,
    pub tuple_fields: Vec<((usize, usize), TypeRef)>,
    /// Tuple variants of a known local enum used in evaluated macro arguments.
    pub variant_sites: Vec<usize>,
    /// Indices into chains ordered by factory name. A nested argument can
    /// put the enclosing factory first but its receiver method last.
    factories: Vec<(usize, usize)>,
    /// The token trees whose tokens are not read as calls: the arguments of
    /// a standard macro in `UNEVALUATED_MACROS`, attribute input and
    /// `macro_rules!` bodies or arguments to a provably empty local macro.
    /// Ordered by start; nested ones are left out.
    /// The arguments of any other macro, of this repository or another
    /// crate, are not here: what it does with its tokens is not in the
    /// tree, so they are left to the passes that read the source as text.
    pub unread: Vec<Range<usize>>,
    /// The arguments of each standard macro invoked by its bare name, with
    /// that name: a `macro_rules!` macro of the same name elsewhere in the
    /// repository may be the one invoked, so what the tree read of them
    /// holds only when the repository defines none. Ordered by start;
    /// nested ones are kept.
    pub shadowable: Vec<(Range<usize>, String)>,
    /// The outermost of `shadowable` whose name the repository defines,
    /// computed on first use.
    shadowed: std::cell::OnceCell<Vec<Range<usize>>>,
    /// The names this file's `macro_rules!` definitions declare.
    pub macros: Vec<String>,
    /// Each function item's byte range and declared return type, ordered by
    /// start.
    returns: Vec<(Range<usize>, Returns)>,
    /// End byte of a concrete TryFrom implementation's method and whether
    /// it takes &str. Inherent functions and unsolved generics are absent.
    pub conversions: Vec<(usize, bool)>,
    /// The byte ranges of the function items whose declared return type
    /// holds its type in a `Box`, `Rc`, `Arc` or `Pin`, ordered by start.
    pointed: Vec<Range<usize>>,
    /// Each `let` initializer built as a chain's receiver is, by where it
    /// starts, ordered.
    bound: Vec<(usize, Bound)>,
    /// Where each type declared in a module (not in a block) ends, and the
    /// path of inline modules around it, ordered by end.
    declared: Vec<(usize, Vec<String>)>,
    /// What each module of the file imports, by its inline path.
    imports: HashMap<Vec<String>, Imports>,
    /// The method calls on declared places, and the file's traits.
    pub places: places::Places,
}

/// The types a module imports by name, and the modules it imports whole.
#[derive(Debug, Default)]
pub(crate) struct Imports {
    pub names: HashMap<String, TypeRef>,
    pub globs: Vec<(Root, Vec<String>)>,
    /// The modules it imports, by the name it gives them.
    pub modules: HashMap<String, (Root, Vec<String>)>,
    /// The names and the positions of `globs` a `pub use` re-exports.
    pub exported: HashSet<String>,
    pub exported_globs: HashSet<usize>,
}

impl Facts {
    pub(crate) fn factory_at(&self, at: usize) -> Option<&Chain> {
        let i = self
            .factories
            .binary_search_by_key(&at, |&(start, _)| start)
            .ok()?;
        self.chains.get(self.factories[i].1)
    }

    /// Whether the function item a symbol spans, as `returns` finds it,
    /// returns its type in a smart pointer, whose own methods a call on the
    /// result reaches first.
    pub(crate) fn pointed(&self, range: Range<usize>) -> bool {
        let i = self.pointed.partition_point(|r| r.start < range.start);
        self.pointed[i..]
            .iter()
            .take_while(|r| r.start < range.end)
            .any(|r| r.end == range.end)
    }

    /// The return type of the function item a symbol spans: it ends where
    /// `range` ends and starts inside it (a symbol's range can also cover
    /// the item's attributes and doc comments).
    pub(crate) fn returns(&self, range: Range<usize>) -> Option<&Returns> {
        let i = self.returns.partition_point(|(r, _)| r.start < range.start);
        self.returns[i..]
            .iter()
            .take_while(|(r, _)| r.start < range.end)
            .find(|(r, _)| r.end == range.end)
            .map(|(_, returns)| returns)
    }

    /// The inline modules around the type declared in a module whose
    /// declaration ends at `end`: its module path from the file's module.
    pub(crate) fn inline_path(&self, end: usize) -> Option<&[String]> {
        let i = self.declared.binary_search_by_key(&end, |(e, _)| *e).ok()?;
        Some(&self.declared[i].1)
    }

    /// What the module at an inline path of this file imports.
    pub(crate) fn imports(&self, inline: &[String]) -> Option<&Imports> {
        self.imports.get(inline)
    }

    /// The value of the `let` initializer that starts at offset `at`, when
    /// it is a struct literal or an associated call.
    pub(crate) fn bound(&self, at: usize) -> Option<&Bound> {
        let i = self
            .bound
            .binary_search_by_key(&at, |(start, _)| *start)
            .ok()?;
        Some(&self.bound[i].1)
    }

    /// Whether offset `at` lies in a token tree whose tokens are not read.
    pub(crate) fn unread_at(&self, at: usize) -> bool {
        let i = self.unread.partition_point(|r| r.start <= at);
        i > 0 && self.unread[i - 1].contains(&at)
    }

    /// Whether offset `at` lies in the arguments of a bare standard macro
    /// name that a `macro_rules!` macro of the repository, one of
    /// `defined`, may stand for: neither the calls nor the unread tokens
    /// the tree found there hold. `defined` must be the same set on every
    /// call, the names of one run.
    pub(crate) fn shadowed_at(
        &self,
        at: usize,
        defined: &std::collections::HashSet<String>,
    ) -> bool {
        let shadowed = self.shadowed.get_or_init(|| {
            let mut ranges: Vec<_> = self
                .shadowable
                .iter()
                .filter(|(_, name)| defined.contains(name))
                .map(|(r, _)| r.clone())
                .collect();
            ranges.sort_unstable_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
            let mut outer: Vec<Range<usize>> = Vec::new();
            for r in ranges {
                if outer.last().is_none_or(|last| r.start >= last.end) {
                    outer.push(r);
                }
            }
            outer
        });
        let i = shadowed.partition_point(|r| r.start <= at);
        i > 0 && shadowed[i - 1].contains(&at)
    }
}

/// What `Self` names around a node: the `impl` target's path and the scope
/// it is written in.
type SelfPath = Option<(usize, Vec<String>)>;

/// A name a scope declares directly.
#[derive(Clone, Copy, Debug)]
enum Item {
    /// A struct, enum, union or trait, ending at this offset.
    Type(usize),
    /// A type alias, which this module does not follow.
    Alias,
    /// An inline module and its scope.
    Inline(usize),
    /// `mod m;`: a module in a file of its own.
    File,
    /// Declared more than once, as under `#[cfg]`: which one is meant is
    /// not in the tree.
    Ambiguous,
}

/// A block or a module of the file.
#[derive(Debug, Default)]
struct Scope {
    parent: Option<usize>,
    /// The nearest module scope; itself for a module.
    module: usize,
    /// For an inline module: its name.
    name: Option<String>,
    items: HashMap<String, Item>,
    /// `use` names and their paths; `None` when one name is imported twice.
    uses: HashMap<String, Option<Vec<String>>>,
    globs: Vec<Vec<String>>,
    /// The names of `uses`, and the positions of `globs`, a `pub` of any
    /// extent re-exports. Another import is seen only in this module and
    /// the ones inside it.
    exported: HashSet<String>,
    exported_globs: HashSet<usize>,
}

/// What a path resolves to.
#[derive(Debug)]
enum Found {
    Type(TypeRef),
    /// A module of this file, by its scope.
    Module(usize),
    /// A module outside this file, by its crate and its path from that
    /// crate's root.
    Outside(Root, Vec<String>),
    Unknown,
}

/// Recursion bound for `use` declarations that lead through one another.
const MAX_DEPTH: u8 = 8;

/// Resolution steps one path may take; past them it names nothing. `use`
/// aliases that lead through one another could otherwise take time
/// exponential in their depth.
const MAX_STEPS: u32 = 512;

struct Scopes<'w> {
    scopes: Vec<Scope>,
    /// The file's module path from its crate's root, when known.
    module: Option<Vec<String>>,
    /// Whether a crate name names a package of this repository.
    workspace: &'w dyn Fn(&str) -> bool,
    steps: std::cell::Cell<u32>,
}

// This part has no access to crate paths or workspace names. Only the
// link step may answer type and import lookups.
struct LocalScopes {
    scopes: Vec<Scope>,
}

impl LocalScopes {
    fn new_scope(&mut self, parent: usize, name: Option<String>) -> usize {
        let id = self.scopes.len();
        let module = match name {
            Some(_) => id,
            None => self.scopes[parent].module,
        };
        self.scopes.push(Scope {
            parent: Some(parent),
            module,
            name,
            ..Default::default()
        });
        id
    }

    fn declare(&mut self, scope: usize, name: String, item: Item) {
        self.scopes[scope]
            .items
            .entry(name)
            .and_modify(|i| *i = Item::Ambiguous)
            .or_insert(item);
    }
}

impl Scopes<'_> {
    /// The inline modules from the file's top to module scope `m`.
    fn path(&self, m: usize) -> Vec<String> {
        let mut path = Vec::new();
        let mut at = Some(m);
        while let Some(s) = at {
            let scope = &self.scopes[s];
            path.extend(scope.name.iter().cloned());
            at = scope.parent.map(|p| self.scopes[p].module);
        }
        path.reverse();
        path
    }

    /// The type a path written in `scope` names.
    fn type_at(&self, scope: usize, segments: &[String]) -> Option<TypeRef> {
        self.steps.set(0);
        let found = self.resolve(scope, segments, 0, true);
        // Past the budget, a lookup that gave up may have let an outer
        // namesake through: no type.
        if self.steps.get() > MAX_STEPS {
            return None;
        }
        match found {
            Found::Type(ty) => Some(ty),
            _ => None,
        }
    }

    /// Whether a wrapper's path written in `scope`, such as `Result`,
    /// `io::Result` or `Box`, certainly names no type of this repository:
    /// nothing declares or imports the name, so it is the prelude's, or
    /// the path leads into a crate no package of this repository is.
    fn standard(&self, scope: usize, segments: &[String]) -> bool {
        self.steps.set(0);
        let found = self.resolve(scope, segments, 0, true);
        if self.steps.get() > MAX_STEPS {
            return false;
        }
        match found {
            Found::Outside(Root::Crate(head), _)
            | Found::Type(TypeRef::Elsewhere {
                module: (Root::Crate(head), _),
                ..
            }) => !(self.workspace)(&head),
            _ => false,
        }
    }

    /// `globs` says whether glob imports are followed; never inside the
    /// resolution of a glob import, which keeps the search linear.
    fn resolve(&self, scope: usize, segments: &[String], depth: u8, globs: bool) -> Found {
        let Some((head, rest)) = segments.split_first() else {
            return Found::Unknown;
        };
        self.steps.set(self.steps.get() + 1);
        if depth > MAX_DEPTH || self.steps.get() > MAX_STEPS {
            return Found::Unknown;
        }
        let (mut at, rest) = match head.as_str() {
            // `::name` is always another crate.
            "::" => match rest.split_first() {
                Some((name, rest)) => (Found::Outside(Root::Crate(name.clone()), Vec::new()), rest),
                None => (Found::Unknown, rest),
            },
            "crate" if self.module.is_some() => (self.outside(Root::Own, Vec::new()), rest),
            "crate" => (Found::Unknown, rest),
            "self" => (Found::Module(self.scopes[scope].module), rest),
            "super" => (self.parent(self.scopes[scope].module), rest),
            // `Self::Item` is an associated item, never a module.
            "Self" => (Found::Unknown, rest),
            name => (self.lookup(scope, name, depth, globs), rest),
        };
        for (i, segment) in rest.iter().enumerate() {
            let last = i + 1 == rest.len();
            at = match (at, segment.as_str()) {
                (Found::Module(m), "super") => self.parent(m),
                (Found::Outside(root, path), "super") if !path.is_empty() => {
                    self.outside(root, path[..path.len() - 1].to_vec())
                }
                (at @ (Found::Module(_) | Found::Outside(..)), "self") => at,
                (Found::Module(m), _) => self
                    .member(m, segment, depth, globs)
                    .unwrap_or(Found::Unknown),
                (Found::Outside(root, path), _) => self.step_outside(root, path, segment, last),
                // A type's associated item, or nothing the tree can tell.
                _ => Found::Unknown,
            };
        }
        at
    }

    /// `name` as the first segment of a path in `scope`: declared in the
    /// scope or an enclosing one up to its module, imported there, or
    /// brought in by a glob import. Anything else may be another crate of
    /// that name; the prelude or a macro's output names nothing the tree
    /// can tell.
    fn lookup(&self, scope: usize, name: &str, depth: u8, globs: bool) -> Found {
        let mut chain = vec![scope];
        let mut s = scope;
        while self.scopes[s].module != s {
            match self.scopes[s].parent {
                Some(p) => {
                    s = p;
                    chain.push(p);
                }
                None => break,
            }
        }
        for &s in &chain {
            if let Some(found) = self.member(s, name, depth, globs) {
                return found;
            }
        }
        Found::Outside(Root::Crate(name.to_owned()), Vec::new())
    }

    /// `name` declared or imported directly in `scope`, or brought in by one
    /// of its glob imports.
    fn member(&self, scope: usize, name: &str, depth: u8, globs: bool) -> Option<Found> {
        let s = &self.scopes[scope];
        if let Some(item) = s.items.get(name) {
            return Some(match *item {
                Item::Type(end) => Found::Type(TypeRef::Here {
                    name: name.to_owned(),
                    end,
                }),
                Item::Inline(m) => Found::Module(m),
                Item::File => match &self.module {
                    Some(file) => {
                        let mut path = file.clone();
                        path.extend(self.path(s.module));
                        path.push(name.to_owned());
                        Found::Outside(Root::Own, path)
                    }
                    None => Found::Unknown,
                },
                Item::Alias | Item::Ambiguous => Found::Unknown,
            });
        }
        if let Some(path) = s.uses.get(name) {
            return Some(match path {
                Some(path) => self.resolve(scope, path, depth + 1, globs),
                None => Found::Unknown,
            });
        }
        if !globs {
            return None;
        }
        // A glob import shadows the names of enclosing scopes, so one this
        // scope cannot follow leaves the name unknown here.
        let mut found = Vec::new();
        let mut outside = Vec::new();
        let mut external = Vec::new();
        let mut unknown = false;
        for glob in &s.globs {
            match self.resolve(scope, glob, depth + 1, false) {
                Found::Module(m) if m == scope => {}
                // A module whose own globs this one cannot follow may
                // supply the name through them.
                Found::Module(m)
                    if self.scopes[m].uses.contains_key(name)
                        && !self.scopes[m].items.contains_key(name)
                        && !self.scopes[m].exported.contains(name)
                        && !self.within(scope, m) => {}
                Found::Module(m) => match self.member(m, name, depth + 1, false) {
                    None if !self.scopes[m].globs.is_empty() => unknown = true,
                    supplied => found.extend(supplied),
                },
                // A crate no package of this repository is.
                Found::Outside(Root::Crate(head), path) if !(self.workspace)(&head) => {
                    external.push((Root::Crate(head), path))
                }
                Found::Outside(root, path) => outside.push((root, path)),
                // Another crate's module, an enum's variants, or a glob
                // past the bounds.
                _ => unknown = true,
            }
        }
        // Code that compiles takes a name from one glob only, so a name one
        // glob of this repository supplies is not also another crate's; a
        // glob into another file of this repository supplies only a type
        // declared at that module.
        match (
            found.len(),
            outside.as_slice(),
            external.as_slice(),
            unknown,
        ) {
            (0, [], [], false) => None,
            (1, [], _, false) => found.pop(),
            (0, [module], _, false) | (0, [], [module], false) => {
                Some(Found::Type(TypeRef::Elsewhere {
                    name: name.to_owned(),
                    module: module.clone(),
                    exact: true,
                }))
            }
            // Several globs may supply it: the one that does is known only
            // from their files.
            (0, modules, others, false) => Some(Found::Type(TypeRef::Among {
                name: name.to_owned(),
                modules: modules.iter().chain(others).cloned().collect(),
            })),
            _ => Some(Found::Unknown),
        }
    }

    /// What module scope `m` imports, for the files that name a type
    /// through it.
    fn imports(&self, m: usize) -> Imports {
        let scope = &self.scopes[m];
        let mut out = Imports::default();
        // The path of a module outside the file, or in it when that is known.
        let place = |found: Found| match found {
            Found::Outside(root, path) => Some((root, path)),
            Found::Module(inner) if inner != m => {
                let mut path = self.module.clone()?;
                path.extend(self.path(inner));
                Some((Root::Own, path))
            }
            _ => None,
        };
        for (name, path) in &scope.uses {
            if !crate::unicode::capitalised(name) {
                self.steps.set(0);
                let found = path.as_ref().map(|p| self.resolve(m, p, 0, false));
                if let Some(module) = found.and_then(place) {
                    out.modules.insert(name.clone(), module);
                    if scope.exported.contains(name) {
                        out.exported.insert(name.clone());
                    }
                }
                continue;
            }
            if let Some(ty) = path.as_ref().and_then(|p| self.type_at(m, p)) {
                out.names.insert(name.clone(), ty);
                if scope.exported.contains(name) {
                    out.exported.insert(name.clone());
                }
            }
        }
        for (i, glob) in scope.globs.iter().enumerate() {
            self.steps.set(0);
            let before = out.globs.len();
            out.globs.extend(place(self.resolve(m, glob, 0, false)));
            if scope.exported_globs.contains(&i) {
                out.exported_globs.extend(before..out.globs.len());
            }
        }
        out
    }

    /// Whether `scope` is module scope `m` or lies inside it.
    fn within(&self, scope: usize, m: usize) -> bool {
        std::iter::successors(Some(scope), |&s| self.scopes[s].parent).any(|s| s == m)
    }

    /// The module containing module scope `m`.
    fn parent(&self, m: usize) -> Found {
        match self.scopes[m].parent {
            Some(p) => Found::Module(self.scopes[p].module),
            None => match &self.module {
                Some(file) if !file.is_empty() => {
                    self.outside(Root::Own, file[..file.len() - 1].to_vec())
                }
                _ => Found::Unknown,
            },
        }
    }

    /// The module at `path` from the root of crate `root`: a module of this
    /// file when the path leads into it.
    fn outside(&self, root: Root, path: Vec<String>) -> Found {
        if root != Root::Own {
            return Found::Outside(root, path);
        }
        let Some(file) = &self.module else {
            return Found::Unknown;
        };
        let Some(inner) = path.strip_prefix(file.as_slice()) else {
            return Found::Outside(root, path);
        };
        let mut m = 0;
        for segment in inner {
            match self.scopes[m].items.get(segment) {
                Some(Item::Inline(next)) => m = *next,
                Some(Item::File) => return Found::Outside(root, path),
                _ => return Found::Unknown,
            }
        }
        Found::Module(m)
    }

    fn step_outside(&self, root: Root, mut path: Vec<String>, segment: &str, last: bool) -> Found {
        if !crate::unicode::capitalised(segment) {
            path.push(segment.to_owned());
            return self.outside(root, path);
        }
        if !last {
            return Found::Unknown;
        }
        Found::Type(TypeRef::Elsewhere {
            name: segment.to_owned(),
            module: (root, path),
            exact: false,
        })
    }
}

/// A chain as the walk finds it, before its type path is resolved.
struct Pending {
    chain: Chain,
    scope: usize,
    segments: Vec<String>,
}

/// A return type as the walk finds it.
#[derive(Clone)]
enum PendingReturn {
    SelfType,
    Path(usize, Vec<String>),
    /// A generic type other than the smart pointers, `Result` and `Option`.
    Generic(usize, Vec<String>),
    Tried(Box<PendingReturn>),
    /// The type read through the smart pointers, `Result` or `Option`
    /// whose paths are written in the scope: it holds only if each of them
    /// is the standard one, not a type of this repository by that name.
    Wrapped(usize, Vec<Vec<String>>, Box<PendingReturn>),
    Outside,
    Unknown,
}

/// What the walk carries down to a node.
#[derive(Clone)]
struct Context {
    parameters: std::rc::Rc<Vec<String>>,
    /// What `Self` names: `None` outside an `impl`, inside a trait or an
    /// `impl` of no plain type path or of a type parameter, and in a
    /// function item nested in a body.
    self_path: SelfPath,
    /// The type parameters in scope.
    generics: Vec<String>,
    // The bound is resolved where it was written, before local imports.
    bounds: std::rc::Rc<Vec<TraitBound>>,
    /// The associated types the enclosing `impl` declares, by name.
    associated: std::rc::Rc<Vec<(String, PendingReturn)>>,
    /// Whether the node sits directly in an `impl` or trait body, where a
    /// function item keeps that `Self`.
    items: bool,
    /// The innermost function item around the node.
    function: Option<Range<usize>>,
    around: places::Around,
    block_end: Option<usize>,
    scope: usize,
    /// How deep the node is in the tree.
    depth: u32,
}

// A clean declaration tree can supply all syntactic receiver sites. The
// workspace is not yet known then. Transfer the owned paths to the first
// resolver of this file, which caches the finished facts for all callers.
pub(crate) struct PendingFacts(std::sync::Mutex<Option<Syntax>>);

impl std::fmt::Debug for PendingFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Rust receiver sites")
    }
}

type PendingAssociated = (
    usize,
    Vec<String>,
    usize,
    Range<usize>,
    String,
    Option<usize>,
    bool,
);
type PendingVariant = (usize, Vec<String>, String, usize);
struct Syntax {
    places: places::Places,
    associated: Vec<PendingAssociated>,
    nonlocal_calls: Vec<usize>,
    bare_calls: Vec<PendingBare>,
    constant_receivers: HashMap<usize, usize>,
    generic_paths: Vec<(Range<usize>, Range<usize>)>,
    generic_functions: Vec<usize>,
    standard_paths: Vec<(usize, Vec<String>, usize)>,
    fields: Vec<(usize, PendingReturn)>,
    tuple_fields: Vec<((usize, usize), PendingReturn)>,
    field_paths: Option<field_paths::Paths>,
    conversions: Vec<(usize, usize, Vec<String>, bool)>,
    variants: HashMap<usize, std::collections::HashSet<String>>,
    variant_sites: Vec<PendingVariant>,
    scopes: Box<[Scope]>,
    pending: Vec<Pending>,
    returns: Vec<(Range<usize>, PendingReturn)>,
    pointed: Vec<Range<usize>>,
    bound: Vec<(usize, usize, Vec<String>, Built)>,
    unread: Vec<Range<usize>>,
    macros: Vec<String>,
    local_macros: Vec<String>,
    shadowable: Vec<(Range<usize>, String)>,
}

pub(crate) fn project(file: &mut File, tree: &Tree) {
    let Ok(source) = std::str::from_utf8(&file.content) else {
        return;
    };
    // The extension and generic-parameter readers need workspace names
    // and a live tree together. Keep those files on the timed link path.
    if file.id.ends_with(".rs")
        && ["*const", "*mut", "trait ", "impl<"]
            .iter()
            .any(|s| source.contains(s))
    {
        return;
    }
    let sites = read(unsafe { ts_tree_root_node(tree.0) }, source, file);
    file.facts.get_or_insert_with(Default::default).rust =
        Some(Box::new(PendingFacts(std::sync::Mutex::new(Some(sites)))));
}

fn read(root: Node, source: &str, file: &File) -> Syntax {
    let selected = file.use_rust_resolver();
    let src = source.as_bytes();
    let mut scopes = LocalScopes {
        scopes: vec![Scope::default()],
    };
    let mut pending = Vec::new();
    let mut associated = Vec::new();
    let mut nonlocal_calls = Vec::new();
    let mut bare_calls = Vec::new();
    let mut constants = HashMap::new();
    let mut generic_receivers = Vec::new();
    let mut generic_paths = Vec::new();
    let mut generic_functions = Vec::new();
    let mut standard_paths = Vec::new();
    let mut variants = HashMap::<usize, std::collections::HashSet<String>>::new();
    let mut returns = Vec::new();
    let mut fields = Vec::new();
    let mut tuple_fields = Vec::new();
    let mut field_paths =
        (selected && file.id.ends_with(".rs") && !root.has_error() && source.contains('.'))
            .then(field_paths::Paths::default);
    let mut conversions = Vec::new();
    let mut pointed = Vec::new();
    let mut bound = Vec::new();
    let mut macros = Vec::new();
    let mut defined_macros = Vec::new();
    let mut local_macros = Vec::new();
    let may_export = source.contains("macro_export");
    let mut unread = Vec::new();
    let mut places = places::Places::default();
    let mut walk = vec![(
        root,
        Context {
            parameters: Default::default(),
            self_path: None,
            generics: Vec::new(),
            bounds: Default::default(),
            associated: Default::default(),
            items: false,
            function: None,
            around: Default::default(),
            block_end: None,
            scope: 0,
            depth: 0,
        },
    )];
    while let Some((n, mut cx)) = walk.pop() {
        // The tree reads nothing past the walk limit.
        if cx.depth >= LIMIT {
            continue;
        }
        if let Some(paths) = &mut field_paths {
            if matches!(
                n.ty(),
                b"call_expression"
                    | b"field_declaration"
                    | b"let_declaration"
                    | b"let_condition"
                    | b"for_expression"
                    | b"match_arm"
            ) {
                paths.visit(n, src, &cx);
            }
        }
        let mut inner_items = false;
        let mut descend = true;
        places.enter(n, src, &mut cx);
        match n.ty() {
            b"impl_item" => {
                cx.generics = type_parameters(n, src);
                cx.bounds = inline_bounds(n, src, cx.scope, &[]);
                cx.self_path = n
                    .field(b"type")
                    .and_then(|t| segments(t, src))
                    .filter(|s| s != &["Self"] && !cx.generics.contains(&s[0]))
                    .map(|s| (cx.scope, s));
                cx.associated = std::rc::Rc::new(associated_types(n, src, &cx));
            }
            b"trait_item" => {
                cx.self_path = None;
                cx.generics = type_parameters(n, src);
                cx.bounds = inline_bounds(n, src, cx.scope, &[]);
                cx.associated = Default::default();
                declare_type(&mut scopes, cx.scope, n, src, Item::Type(n.end()));
            }
            b"struct_item" | b"enum_item" | b"union_item" => {
                cx.generics = type_parameters(n, src);
                cx.bounds = Default::default();
                declare_type(&mut scopes, cx.scope, n, src, Item::Type(n.end()));
            }
            b"ordered_field_declaration_list" => {
                if let Some(owner) = n.parent().filter(|p| p.ty() == b"struct_item") {
                    // A cfg attribute can change the index of every field
                    // following it. Never renumber a partially known tuple.
                    let items = n.children();
                    if !items
                        .iter()
                        .any(|t| matches!(t.ty(), b"attribute_item" | b"ERROR"))
                    {
                        for (index, ty) in items
                            .into_iter()
                            .filter(|t| {
                                !matches!(
                                    t.ty(),
                                    b"visibility_modifier" | b"line_comment" | b"block_comment"
                                )
                            })
                            .enumerate()
                        {
                            if !pointer(ty, src) {
                                tuple_fields
                                    .push(((owner.end(), index), declared_type(ty, src, &cx)));
                            }
                        }
                    }
                }
            }
            b"field_declaration" => {
                if let Some(ty) = n.field(b"type").filter(|ty| !pointer(*ty, src)) {
                    fields.push((n.end(), declared_type(ty, src, &cx)));
                }
            }
            b"enum_variant"
                if n.field(b"body")
                    .is_some_and(|body| body.ty() == b"ordered_field_declaration_list") =>
            {
                if let (Some(owner), Some(name)) = (
                    n.parent()
                        .and_then(Node::parent)
                        .filter(|p| p.ty() == b"enum_item"),
                    n.field(b"name").and_then(|t| text(t, src)),
                ) {
                    variants.entry(owner.end()).or_default().insert(name);
                }
            }
            b"const_item" | b"static_item" if selected && !cx.items && cx.function.is_none() => {
                if let (Some(name), Some(ty)) = (
                    n.field(b"name").and_then(|t| text(t, src)),
                    n.field(b"type"),
                ) {
                    let index = places.declared_type(ty, src, &cx);
                    constants
                        .entry((cx.scope, name))
                        .and_modify(|v| *v = None)
                        .or_insert(Some(index));
                }
            }
            // An associated type of an `impl` or trait is no item of the
            // module.
            b"type_item" if !cx.items => declare_type(&mut scopes, cx.scope, n, src, Item::Alias),
            b"mod_item" => {
                if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
                    if n.field(b"body").is_some() {
                        let inner = scopes.new_scope(cx.scope, Some(name.clone()));
                        scopes.declare(cx.scope, name, Item::Inline(inner));
                        cx.scope = inner;
                    } else {
                        scopes.declare(cx.scope, name, Item::File);
                    }
                }
            }
            b"block" => {
                cx.scope = scopes.new_scope(cx.scope, None);
                cx.block_end = Some(n.end());
            }
            // `extern crate a as b;` names the crate `a` `b`.
            b"extern_crate_declaration" => {
                if let (Some(name), Some(alias)) = (
                    n.field(b"name").and_then(|t| text(t, src)),
                    n.field(b"alias").and_then(|t| text(t, src)),
                ) {
                    scopes.scopes[cx.scope].uses.insert(alias, Some(vec![name]));
                }
                descend = false;
            }
            b"use_declaration" => {
                if let Some(argument) = n.field(b"argument") {
                    let s = &mut scopes.scopes[cx.scope];
                    let globs = s.globs.len();
                    uses(argument, src, &mut s.uses, &mut s.globs);
                    if n.children()
                        .iter()
                        .any(|c| c.ty() == b"visibility_modifier")
                    {
                        s.exported_globs.extend(globs..s.globs.len());
                        let mut names = HashMap::new();
                        uses(argument, src, &mut names, &mut Vec::new());
                        s.exported.extend(names.into_keys());
                    }
                }
                descend = false;
            }
            b"declaration_list" => inner_items = cx.items,
            b"function_item" => {
                if !cx.items {
                    cx.self_path = None;
                    cx.generics.clear();
                    cx.associated = Default::default();
                }
                if selected && n.field(b"type_parameters").is_some() {
                    generic_functions.push(n.end());
                }
                cx.function = Some(n.start()..n.end());
                cx.parameters = std::rc::Rc::new(
                    n.field(b"parameters")
                        .into_iter()
                        .flat_map(Node::children)
                        .filter_map(|p| p.field(b"pattern"))
                        .filter(|p| p.ty() == b"identifier")
                        .filter_map(|p| text(p, src))
                        .collect(),
                );
                cx.generics.extend(type_parameters(n, src));
                let outer = if cx.items { cx.bounds.as_slice() } else { &[] };
                cx.bounds = inline_bounds(n, src, cx.scope, outer);
                if cx.items
                    && n.field(b"name")
                        .is_some_and(|name| name.text(src) == b"try_from")
                {
                    if let Some((path, string)) = conversion(n, src) {
                        conversions.push((n.end(), cx.scope, path, string));
                    }
                }
                let declared = return_type(n, src, &cx);
                if n.field(b"return_type").is_some_and(|ty| pointer(ty, src)) {
                    pointed.push(n.start()..n.end());
                }
                returns.push((n.start()..n.end(), declared));
            }
            b"call_expression" => {
                if let Some(mut callee) = n.field(b"function") {
                    let generic = selected && callee.ty() == b"generic_function";
                    if generic {
                        callee = callee.field(b"function").unwrap_or(callee);
                        if let Some(value) =
                            callee.field(b"value").filter(|v| v.ty() == b"identifier")
                        {
                            if let Some(name) = text(value, src) {
                                generic_receivers.push((value.start(), cx.scope, name));
                            }
                        }
                        if let (Some(path), Some(name)) =
                            (callee.field(b"path"), callee.field(b"name"))
                        {
                            generic_paths
                                .push((path.start()..path.end(), name.start()..name.end()));
                        }
                    }
                    if callee.ty() == b"identifier"
                        && !cx.parameters.is_empty()
                        && text(callee, src).is_some_and(|name| cx.parameters.contains(&name))
                    {
                        nonlocal_calls.push(callee.start());
                    } else if selected
                        && callee.ty() == b"identifier"
                        && (generic
                            || text(callee, src).is_some_and(|name| {
                                crate::edges::resolver::formerly_filtered(&name)
                            }))
                    {
                        bare_calls.push(PendingBare::new(callee, &cx));
                    } else if callee.ty() == b"scoped_identifier" {
                        if let (Some(path), Some(name)) =
                            (callee.field(b"path"), callee.field(b"name"))
                        {
                            if path.text(src).starts_with(b"std")
                                || path.text(src).starts_with(b"core")
                                || path.text(src).starts_with(b"alloc")
                            {
                                if let Some(segments) = segments(path, src).filter(|s| {
                                    s.first().is_some_and(|x| {
                                        matches!(x.as_str(), "std" | "core" | "alloc")
                                    })
                                }) {
                                    standard_paths.push((cx.scope, segments, name.start()));
                                }
                            }
                        }
                    }
                }
                if let Some((scope, path, site, name, via_bound)) =
                    associated_call(n, src, &cx, &mut nonlocal_calls)
                {
                    associated.push((
                        scope,
                        path,
                        n.start(),
                        site,
                        name,
                        cx.function.as_ref().map(|r| r.end),
                        via_bound,
                    ));
                }
                if let Some(found) = chain(n, src, &cx) {
                    pending.push(found);
                }
            }
            b"let_declaration" => {
                if let Some(found) = n.field(b"value").and_then(|v| let_value(v, src, &cx)) {
                    bound.push(found);
                }
            }
            b"macro_definition" => {
                if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
                    // A local macro is in textual scope only from its
                    // declaration to the end of the enclosing block.
                    // Export attributes can make block macros crate-visible.
                    if let Some(end) = cx.block_end.filter(|_| selected && !may_export) {
                        local_macros.push((n.end()..end, name, empty_expansion(n, src)));
                    } else {
                        defined_macros.push(name);
                    }
                }
                unread.push(n.start()..n.end());
                descend = false;
            }
            b"macro_invocation" => {
                if let Some(args) = n.children().into_iter().find(|c| c.ty() == b"token_tree") {
                    let path = n.field(b"macro").and_then(|m| segments(m, src));
                    macros.push((path, args, cx.clone()));
                }
                descend = false;
            }
            // Attribute and derive input.
            b"token_tree" => {
                unread.push(n.start()..n.end());
                descend = false;
            }
            _ => {}
        }
        places.visit(n, src, &cx);
        if !descend {
            continue;
        }
        // Only an `impl` or trait body hands its `Self` to its items.
        let body = matches!(n.ty(), b"impl_item" | b"trait_item");
        for child in n.children().into_iter().rev() {
            let mut cx = cx.clone();
            cx.items = inner_items || body && child.ty() == b"declaration_list";
            cx.depth += 1;
            walk.push((child, cx));
        }
    }
    let standard = Standard {
        defined: defined_macros,
        local: local_macros,
        scopes: &scopes,
    };
    let mut shadowable = Vec::new();
    let mut variant_sites = Vec::new();
    for (path, args, cx) in macros {
        let class = path
            .as_deref()
            .map_or(Macro::Foreign, |p| standard.class(p, args.start()));
        // Its tokens are searched for calls by name all the same.
        let inner = places::bound_names(
            inside(args),
            path.as_ref()
                .and_then(|p| p.last())
                .is_some_and(|n| n == "matches"),
            src,
        );
        places.bound_in(args.start()..args.end(), &inner);
        if let (false, Some([name])) = (class == Macro::Foreign, path.as_deref()) {
            shadowable.push((args.start()..args.end(), name.clone()));
        }
        if class != Macro::Unread {
            if selected {
                places.macro_calls_with_bare(args, src, &cx, Some((&mut bare_calls, &inner)));
            } else {
                places.macro_calls(args, src, &cx);
            }
        }
        match class {
            Macro::Evaluating(name) => {
                let groups = arguments(&name, inside(args));
                let mut out = Read {
                    inner: &inner,
                    places: &mut places,
                    chains: &mut pending,
                    variants: &variants,
                    variant_sites: &mut variant_sites,
                    unread: &mut unread,
                    shadowable: &mut shadowable,
                };
                evaluated(groups, src, &cx, &standard, &mut out);
            }
            Macro::Unread => unread.push(args.start()..args.end()),
            Macro::Foreign => {}
        }
    }

    // A generic method on a named constant is a receiver call. Bind it
    // by its declared type, never by the method's terminal name. Locals
    // still take priority when the final scope walk ties each use.
    let constant_receivers = generic_receivers
        .into_iter()
        .filter_map(|(at, mut scope, name)| {
            let module = scopes.scopes[scope].module;
            while scope != module {
                let block = &scopes.scopes[scope];
                if block.uses.contains_key(&name) || !block.globs.is_empty() {
                    return None;
                }
                scope = block.parent?;
            }
            Some((at, constants.get(&(module, name)).copied().flatten()?))
        })
        .collect();
    let macros = standard.defined;
    Syntax {
        local_macros: standard
            .local
            .into_iter()
            .map(|(_, name, _)| name)
            .collect(),
        places,
        associated,
        nonlocal_calls,
        bare_calls,
        constant_receivers,
        generic_paths,
        generic_functions,
        standard_paths,
        fields,
        tuple_fields,
        field_paths,
        conversions,
        variants,
        variant_sites,
        scopes: scopes.scopes.into_boxed_slice(),
        pending,
        returns,
        pointed,
        bound,
        unread,
        macros,
        shadowable,
    }
}

/// The same walk supplies both the shadow check and its cache dependencies.
/// Keep block definitions too. A change in export visibility can promote a
/// name without changing its spelling. Count each file once per name.
pub(crate) fn macro_definitions(
    file: &File,
    budget: Option<&(u64, String)>,
) -> Option<Vec<(String, bool)>> {
    fn names(sites: &Syntax) -> Vec<(String, bool)> {
        let mut names = std::collections::BTreeMap::new();
        for name in &sites.local_macros {
            names.insert(name, false);
        }
        for name in &sites.macros {
            names.insert(name, true);
        }
        names
            .into_iter()
            .map(|(n, visible)| (n.clone(), visible))
            .collect()
    }
    if let Some(slot) = file.facts.as_ref().and_then(|facts| facts.rust.as_ref()) {
        let guard = slot
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sites) = guard.as_ref() {
            return Some(names(sites));
        }
    }
    // A restored declaration can lack its resolution fragment. Some
    // receiver projections also require workspace information at link time.
    let source = String::from_utf8_lossy(&file.content);
    let tree = receiver_tree(file, &source, budget).ok()?;
    Some(names(&read(
        unsafe { ts_tree_root_node(tree.0) },
        &source,
        file,
    )))
}

/// The facts of one Rust file. `module` is the file's module path from its
/// crate's root, when known.
pub(crate) fn facts(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
    module: Option<Vec<String>>,
    workspace: &dyn Fn(&str) -> bool,
) -> Result<Facts, Diagnostic> {
    // A custom receiver deadline still requires its own timed parse.
    let projected = file
        .facts
        .as_ref()
        .and_then(|local| local.rust.as_ref())
        .filter(|_| crate::syntax::default_budget(budget) && source.as_bytes() == file.content)
        .and_then(|slot| {
            slot.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        });
    let (sites, live_tree) = if let Some(sites) = projected {
        (sites, None)
    } else {
        let tree = receiver_tree(file, source, budget)?;
        (
            read(unsafe { ts_tree_root_node(tree.0) }, source, file),
            Some(tree),
        )
    };
    let Syntax {
        mut places,
        associated,
        mut nonlocal_calls,
        mut bare_calls,
        constant_receivers,
        mut generic_paths,
        mut generic_functions,
        standard_paths,
        fields,
        tuple_fields,
        field_paths,
        conversions,
        variants,
        variant_sites,
        scopes,
        pending,
        returns,
        mut pointed,
        bound,
        mut unread,
        macros,
        local_macros: _,
        mut shadowable,
    } = sites;
    let scopes = Scopes {
        scopes: scopes.into_vec(),
        module,
        workspace,
        steps: Default::default(),
    };
    let mut out = Facts::default();
    let src = source.as_bytes();
    if let Some(tree) = live_tree {
        let root = unsafe { ts_tree_root_node(tree.0) };
        // Exclude projected Rattle aliases. Their private lookup paths are
        // Rust paths, but their stable file identities keep the .rt suffix.
        if file.id.ends_with(".rs")
            && !root.has_error()
            && (source.contains("*const") || source.contains("*mut"))
        {
            out.extensions = pointer_extensions::collect(root, src, &scopes);
        }
        if file.id.ends_with(".rs")
            && !root.has_error()
            && (source.contains("trait ") || source.contains("impl<"))
        {
            out.flows = trait_flows::collect(root, src, &scopes);
        }
    }
    for (scope, path, pos) in standard_paths {
        // A glob may export a bare namesake, but that is not evidence
        // for redirecting std::mem::take to bytes::take. Keep explicit
        // aliases and locally declared standard-library names in play.
        scopes.steps.set(0);
        if matches!(scopes.lookup(scope, &path[0], 0, false),
            Found::Outside(Root::Crate(ref head), ref rest)
                if head == &path[0] && rest.is_empty() && !(scopes.workspace)(head))
        {
            nonlocal_calls.push(pos);
        }
    }
    nonlocal_calls.sort_unstable();
    out.nonlocal_calls = nonlocal_calls;
    generic_paths.sort_unstable_by_key(|(_, name)| name.start);
    out.generic_paths = generic_paths;
    generic_functions.sort_unstable();
    out.generic_functions = generic_functions;
    out.macros = macros;
    let mut variant_sites: Vec<_> = variant_sites
        .into_iter()
        .filter_map(|(scope, path, name, pos)| {
            let TypeRef::Here { end, .. } = scopes.type_at(scope, &path)? else {
                return None;
            };
            variants.get(&end)?.contains(&name).then_some(pos)
        })
        .collect();
    variant_sites.sort_unstable();
    out.variant_sites = variant_sites;
    out.conversions = conversions
        .into_iter()
        .filter(|(_, scope, path, _)| scopes.standard(*scope, path))
        .map(|(end, _, _, string)| (end, string))
        .collect();
    shadowable.sort_unstable_by_key(|(r, _)| r.start);
    out.shadowable = shadowable;
    // A type parameter's path is kept empty.
    let owner = |scope: usize, segments: &[String]| {
        if segments.is_empty() {
            Owner::Parameter
        } else {
            scopes
                .type_at(scope, segments)
                .map_or(Owner::Unknown, Owner::Type)
        }
    };
    for (scope, path, start, site, name, function_end, via_bound) in associated {
        if let Owner::Type(owner) = owner(scope, &path) {
            out.associated.push(Associated {
                via_bound,
                start,
                site,
                name,
                owner,
                function_end,
            });
        }
    }
    out.associated.sort_unstable_by_key(|call| call.site.start);
    for Pending {
        mut chain,
        scope,
        segments,
    } in pending
    {
        chain.ty = owner(scope, &segments);
        out.chains.push(chain);
    }
    out.bound = bound
        .into_iter()
        .map(|(start, scope, segments, built)| {
            let ty = owner(scope, &segments);
            (start, Bound { ty, built })
        })
        .collect();
    // A type read through wrappers that may be types of this repository by
    // their names is Unknown.
    let checked = |mut declared: PendingReturn| loop {
        match declared {
            PendingReturn::Wrapped(scope, wrappers, inner) => {
                if !wrappers.iter().all(|w| scopes.standard(scope, w)) {
                    return PendingReturn::Unknown;
                }
                declared = *inner;
            }
            declared => return declared,
        }
    };
    let one = |declared: PendingReturn| match checked(declared) {
        PendingReturn::SelfType => Returns::SelfType,
        PendingReturn::Path(scope, path) => scopes
            .type_at(scope, &path)
            .map_or(Returns::Unknown, Returns::Named),
        // Another crate's generic type, such as `Cow<Foo>` or a guard,
        // may dereference to a type of this repository.
        PendingReturn::Generic(scope, path) => match scopes.type_at(scope, &path) {
            Some(TypeRef::Elsewhere {
                module: (Root::Crate(head), _),
                ..
            }) if !(scopes.workspace)(&head) => Returns::Unknown,
            Some(ty) => Returns::Named(ty),
            None => Returns::Unknown,
        },
        PendingReturn::Outside => Returns::Outside,
        PendingReturn::Tried(_) | PendingReturn::Wrapped(..) | PendingReturn::Unknown => {
            Returns::Unknown
        }
    };
    let resolve = |declared: PendingReturn| match checked(declared) {
        PendingReturn::Tried(inner) => Returns::Tried(Box::new(one(*inner))),
        declared => one(declared),
    };
    out.tuple_fields = tuple_fields
        .into_iter()
        .filter_map(|(key, ty)| match resolve(ty) {
            Returns::Named(path) => Some((key, path)),
            _ => None,
        })
        .collect();
    out.tuple_fields.sort_unstable_by_key(|&(key, _)| key);
    out.fields = fields
        .into_iter()
        .filter_map(|(end, ty)| match resolve(ty) {
            Returns::Named(path) => Some((end, path)),
            _ => None,
        })
        .collect();
    out.fields.sort_unstable_by_key(|&(end, _)| end);
    if let Some(paths) = field_paths {
        paths.resolve(&mut out, &scopes, src);
    }
    out.bound.sort_unstable_by_key(|(start, _)| *start);
    out.returns = returns
        .into_iter()
        .map(|(range, declared)| (range, resolve(declared)))
        .collect();
    if bare_calls.is_empty() && constant_receivers.is_empty() {
        places.finish(&scopes);
    } else {
        places.finish_with_bare(&scopes, source, &mut bare_calls, &constant_receivers);
    }
    bare_calls.sort_unstable_by_key(|call| call.site.start);
    out.bare_calls = bare_calls.into_iter().map(|call| call.site).collect();
    out.places = places;
    for (i, s) in scopes.scopes.iter().enumerate() {
        if s.module != i {
            continue;
        }
        if !(s.uses.is_empty() && s.globs.is_empty()) {
            out.imports.insert(scopes.path(i), scopes.imports(i));
        }
        let mut path = None;
        for item in s.items.values() {
            if let Item::Type(end) = item {
                let path = path.get_or_insert_with(|| scopes.path(i));
                out.declared.push((*end, path.clone()));
            }
        }
    }
    out.chains.sort_unstable_by_key(|c| c.method.start);
    out.factories = out
        .chains
        .iter()
        .enumerate()
        .filter_map(|(i, c)| Some((c.factory.as_ref()?.start, i)))
        .collect();
    out.factories.sort_unstable();
    out.returns.sort_unstable_by_key(|(r, _)| r.start);
    pointed.sort_unstable_by_key(|r| r.start);
    out.pointed = pointed;
    out.declared.sort_unstable_by_key(|(end, _)| *end);
    unread.sort_unstable_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    for r in unread {
        if out.unread.last().is_none_or(|last| r.start >= last.end) {
            out.unread.push(r);
        }
    }
    Ok(out)
}

fn declare_type(scopes: &mut LocalScopes, scope: usize, n: Node, src: &[u8], item: Item) {
    if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
        scopes.declare(scope, name, item);
    }
}

/// The names one `use` declaration imports, each with its path, and its
/// glob imports. A list nested deeper than `LIMIT` is not read.
pub(super) fn uses(
    argument: Node,
    src: &[u8],
    names: &mut HashMap<String, Option<Vec<String>>>,
    globs: &mut Vec<Vec<String>>,
) {
    let mut import = |name: String, mut path: Vec<String>| {
        // `a::{self as b}` imports `a`.
        if path.len() > 1 && path.last().is_some_and(|s| s == "self") {
            path.pop();
        }
        names
            .entry(name)
            .and_modify(|p| {
                if p.as_ref() != Some(&path) {
                    *p = None;
                }
            })
            .or_insert(Some(path));
    };
    // Each node with the path of the `a::{...}` lists around it.
    let mut stack = vec![(argument, Vec::new(), 0)];
    while let Some((n, prefix, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        match n.ty() {
            b"use_as_clause" => {
                let (Some(path), Some(alias)) = (
                    n.field(b"path").and_then(|p| segments(p, src)),
                    n.field(b"alias").and_then(|a| text(a, src)),
                ) else {
                    continue;
                };
                if alias != "_" {
                    import(alias, [prefix, path].concat());
                }
            }
            b"scoped_use_list" => {
                let mut prefix = prefix;
                if let Some(path) = n.field(b"path") {
                    let Some(path) = segments(path, src) else {
                        continue;
                    };
                    prefix.extend(path);
                }
                if let Some(list) = n.field(b"list") {
                    stack.push((list, prefix, depth + 1));
                }
            }
            b"use_list" => {
                for item in n.children().into_iter().rev() {
                    stack.push((item, prefix.clone(), depth + 1));
                }
            }
            b"use_wildcard" => {
                let mut path = prefix;
                if let Some(inner) = n.children().into_iter().next() {
                    let Some(inner) = segments(inner, src) else {
                        continue;
                    };
                    path.extend(inner);
                }
                globs.push(path);
            }
            // `a::{self}` imports `a`.
            b"self" if !prefix.is_empty() => {
                let name = prefix[prefix.len() - 1].clone();
                import(name, prefix);
            }
            _ => {
                let Some(path) = segments(n, src) else {
                    continue;
                };
                let name = path[path.len() - 1].clone();
                if !matches!(name.as_str(), "self" | "super" | "crate" | "::") {
                    import(name, [prefix, path].concat());
                }
            }
        }
    }
}

// A local definition can hide an evaluating macro such as dbg!. Do not
// expand it. Only empty blocks or unit in *every* arm prove that none of
// the arguments can contribute receiver calls. Leave attributed definitions
// (including cfg-gated ones) and malformed rules to the old fallback.
fn empty_expansion(node: Node, src: &[u8]) -> bool {
    if node.has_error()
        || !node.parent().is_some_and(|p| p.ty() == b"block")
        || node.sibling(false).is_some_and(|prev| {
            matches!(
                prev.ty(),
                b"attribute_item" | b"line_comment" | b"block_comment" | b"ERROR"
            )
        })
    {
        return false;
    }
    let mut rules = node
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"macro_rule")
        .peekable();
    rules.peek().is_some()
        && rules.all(|rule| {
            rule.field(b"right").is_some_and(|body| {
                body.text(src)
                    .iter()
                    .all(|b| b.is_ascii_whitespace() || matches!(*b, b'{' | b'}' | b'(' | b')'))
            })
        })
}

/// What a macro invocation does with the tokens of its arguments.
#[derive(Debug, PartialEq)]
enum Macro {
    /// A standard macro of `EVALUATING_MACROS`: they are expressions.
    Evaluating(String),
    /// A standard unevaluated macro or a local macro with empty expansion.
    Unread,
    /// Any other macro, of this repository or another crate, a name no
    /// standard table holds or one this file defines: what it does with
    /// its tokens is not in the tree, so they are left to the passes that
    /// read the source as text, as before the tree read them.
    Foreign,
}

/// Which macro invocations of a file name a standard macro: the one
/// classification both the tree pass and the guard on the older chain pass
/// read.
struct Standard<'s> {
    /// Possibly visible to other modules.
    defined: Vec<String>,
    local: Vec<(Range<usize>, String, bool)>,
    scopes: &'s LocalScopes,
}

impl Standard<'_> {
    /// What the macro an invocation's path names does with its tokens.
    fn class(&self, path: &[String], at: usize) -> Macro {
        let (absolute, path) = match path.split_first() {
            Some((head, rest)) if head == "::" => (true, rest),
            _ => (false, path),
        };
        let Some((name, qualifier)) = path.split_last() else {
            return Macro::Foreign;
        };
        let standard = |or: Macro| {
            if EVALUATING_MACROS.contains(&name.as_str()) {
                Macro::Evaluating(name.clone())
            } else if UNEVALUATED_MACROS.contains(&name.as_str()) {
                Macro::Unread
            } else {
                or
            }
        };
        match qualifier {
            [] if absolute => Macro::Foreign,
            [] if self.defined.contains(name) => Macro::Foreign,
            [] => {
                let mut local = self
                    .local
                    .iter()
                    .filter(|(scope, n, _)| n == name && scope.contains(&at));
                if let Some((_, _, empty)) = local.next() {
                    return if *empty && local.next().is_none() {
                        Macro::Unread
                    } else {
                        Macro::Foreign
                    };
                }
                // `use std::panic;` imports the module, and `use std::println;`
                // the macro itself, which leaves the standard one.
                let mut imports = self
                    .scopes
                    .scopes
                    .iter()
                    .filter_map(|s| s.uses.get(name))
                    .peekable();
                if imports.peek().is_none() {
                    return standard(Macro::Foreign);
                }
                let imports: Vec<_> = imports.collect();
                if imports.iter().all(|path| {
                    path.as_ref().is_some_and(|p| {
                        p.len() == 2 && STANDARD_CRATES.contains(&p[0].as_str()) && p[1] == *name
                    })
                }) {
                    standard(Macro::Foreign)
                } else {
                    Macro::Foreign
                }
            }
            [krate]
                if STANDARD_CRATES.contains(&krate.as_str())
                    && (absolute || !self.local(krate)) =>
            {
                standard(Macro::Foreign)
            }
            _ => Macro::Foreign,
        }
    }

    /// Whether the file declares or imports `name` in any scope.
    fn local(&self, name: &str) -> bool {
        self.scopes
            .scopes
            .iter()
            .any(|s| s.items.contains_key(name) || s.uses.contains_key(name))
    }
}

/// The groups of a standard macro's argument tokens that are evaluated:
/// all of them, or for `matches!` the scrutinee before its first comma and
/// the guard after the pattern's `if`. Each group is read on its own.
fn arguments(name: &str, tokens: Vec<Node>) -> Vec<Vec<Node>> {
    if name != "matches" {
        return vec![tokens];
    }
    let Some(comma) = tokens.iter().position(|t| t.ty() == b",") else {
        return vec![tokens];
    };
    let mut groups = vec![tokens[..comma].to_vec()];
    if let Some(guard) = tokens[comma..].iter().position(|t| t.ty() == b"if") {
        groups.push(tokens[comma + guard + 1..].to_vec());
    }
    groups
}

/// Where `evaluated` records what it reads.
struct Read<'o> {
    inner: &'o HashSet<String>,
    places: &'o mut places::Places,
    chains: &'o mut Vec<Pending>,
    variants: &'o HashMap<usize, std::collections::HashSet<String>>,
    variant_sites: &'o mut Vec<PendingVariant>,
    unread: &'o mut Vec<Range<usize>>,
    shadowable: &'o mut Vec<(Range<usize>, String)>,
}

impl Read<'_> {
    /// A tuple variant is not a call of an unrelated namesake. Require the
    /// complete path to resolve to an enum declared in this same file.
    fn variant(&self, tokens: &[Node], src: &[u8], cx: &Context) -> Option<PendingVariant> {
        let name = *tokens.last()?;
        let (start, path) = token_path(&tokens[..tokens.len() - 2], src)?;
        if !bounded(tokens, start) {
            return None;
        }
        let (scope, path) = type_scope(path, cx)?;
        Some((scope, path, text(name, src)?, name.start()))
    }
}

/// The chains among the groups of an evaluating macro's argument tokens,
/// and in their nested token trees. The arguments of a macro inside them
/// are classified as a top-level invocation's are; attribute input is
/// unread. Token trees nested deeper than `LIMIT` are not read.
fn evaluated(
    groups: Vec<Vec<Node>>,
    src: &[u8],
    cx: &Context,
    standard: &Standard<'_>,
    out: &mut Read<'_>,
) {
    let mut stack: Vec<_> = groups.into_iter().map(|g| (g, cx.depth)).collect();
    while let Some((tokens, depth)) = stack.pop() {
        token_chains(&tokens, src, cx, out.chains);
        out.places.tokens(&tokens, src, cx, out.inner);
        for (i, tree) in tokens.iter().enumerate() {
            if tree.ty() != b"token_tree" {
                continue;
            }
            let before = |back: usize| i.checked_sub(back).map(|j| tokens[j].ty());
            let attribute = matches!(before(1), Some(b"#")) || matches!(before(2), Some(b"#"));
            if !out.variants.is_empty()
                && before(1) == Some(b"identifier")
                && before(2) == Some(b"::")
                && opens(*tree, b'(', src)
            {
                if let Some(at) = out.variant(&tokens[..i], src, cx) {
                    out.variant_sites.push(at);
                }
            }
            // `path!(..)`; a `!` after anything else negates.
            let invoked = (before(1) == Some(b"!"))
                .then(|| token_path(&tokens[..i - 1], src))
                .flatten()
                .map(|(start, mut path)| {
                    if start > 0 && tokens[start - 1].ty() == b"::" {
                        path.insert(0, "::".to_owned());
                    }
                    let class = standard.class(&path, tree.start());
                    (class, path)
                });
            let range = tree.start()..tree.end();
            if let (false, Some((class, path))) = (attribute, &invoked) {
                if let (false, [name]) = (*class == Macro::Foreign, path.as_slice()) {
                    out.shadowable.push((range.clone(), name.clone()));
                }
            }
            let inner = match invoked.map(|(class, _)| class) {
                _ if attribute => {
                    out.unread.push(range);
                    continue;
                }
                Some(Macro::Unread) => {
                    out.unread.push(range);
                    continue;
                }
                Some(Macro::Foreign) => continue,
                Some(Macro::Evaluating(name)) => arguments(&name, inside(*tree)),
                None => vec![inside(*tree)],
            };
            if depth + 1 >= LIMIT {
                continue;
            }
            stack.extend(inner.into_iter().map(|g| (g, depth + 1)));
        }
    }
}

/// Read the trait on the enclosing impl, not the method name or a
/// parameter spelling which an unrelated inherent function can share.
fn conversion(function: Node, src: &[u8]) -> Option<(Vec<String>, bool)> {
    let owner = function.parent()?.parent()?;
    if owner.ty() != b"impl_item" || owner.field(b"type_parameters").is_some() {
        return None;
    }
    let trait_type = owner.field(b"trait")?;
    let path = segments(trait_type, src)?;
    if path != ["TryFrom"]
        && path != ["std", "convert", "TryFrom"]
        && path != ["core", "convert", "TryFrom"]
    {
        return None;
    }
    let args = trait_type.field(b"type_arguments")?.children();
    let [input] = args.as_slice() else {
        return None;
    };
    let string = match input.ty() {
        b"reference_type" => {
            let parts = input.children();
            let [ty] = parts.as_slice() else { return None };
            ty.text(src) == b"str"
        }
        b"primitive_type" | b"type_identifier" => false,
        _ => return None,
    };
    Some((path, string))
}

/// The type a function item declares it returns, as a method call on the
/// result sees it.
fn return_type(function: Node, src: &[u8], cx: &Context) -> PendingReturn {
    // An `async fn` returns a future of its declared type.
    let asynchronous = function.children().into_iter().any(|c| {
        c.ty() == b"function_modifiers" && c.all_children().iter().any(|m| m.ty() == b"async")
    });
    if asynchronous {
        return PendingReturn::Outside;
    }
    match function.field(b"return_type") {
        Some(ty) => declared_type(ty, src, cx),
        None => PendingReturn::Outside,
    }
}

/// The type a declared type gives a method call: through references and
/// smart pointers, and `Result` or `Option` as what `?` unwraps.
fn declared_type(ty: Node, src: &[u8], cx: &Context) -> PendingReturn {
    let named = |path: Vec<String>| {
        if path == ["Self"] {
            PendingReturn::SelfType
        } else if path[0] == "Self" && path.len() == 2 {
            cx.associated
                .iter()
                .find(|(name, _)| *name == path[1])
                .map_or(PendingReturn::Unknown, |(_, ty)| ty.clone())
        } else if cx.generics.contains(&path[0]) {
            // `T` and `T::Output` name a type parameter or its associated
            // type.
            PendingReturn::Outside
        } else {
            PendingReturn::Path(cx.scope, path)
        }
    };
    // The paths of the wrappers read through, checked once the scopes are
    // complete.
    let mut wrappers = Vec::new();
    let declared = |ty: Node, wrappers: &mut Vec<Vec<String>>| {
        let ty = held(ty, src, wrappers)?;
        if matches!(
            ty.ty(),
            b"unit_type"
                | b"primitive_type"
                | b"tuple_type"
                | b"array_type"
                | b"pointer_type"
                | b"function_type"
                | b"never_type"
        ) {
            return Some((ty, None));
        }
        Some((ty, Some(segments(ty, src)?)))
    };
    let Some((ty, path)) = declared(ty, &mut wrappers) else {
        return PendingReturn::Unknown;
    };
    let read = match path {
        None => PendingReturn::Outside,
        Some(path)
            if ty.ty() == b"generic_type"
                && matches!(path.last().map(String::as_str), Some("Result" | "Option")) =>
        {
            wrappers.push(path);
            let inner = ty
                .field(b"type_arguments")
                .and_then(|args| args.children().into_iter().next())
                .and_then(|ty| declared(ty, &mut wrappers));
            PendingReturn::Tried(Box::new(match inner {
                Some((ty, Some(path))) => generic(ty, named(path)),
                Some((_, None)) => PendingReturn::Outside,
                None => PendingReturn::Unknown,
            }))
        }
        Some(path) => generic(ty, named(path)),
    };
    if wrappers.is_empty() {
        read
    } else {
        PendingReturn::Wrapped(cx.scope, wrappers, Box::new(read))
    }
}

/// A path that a generic type names, marked as such.
fn generic(ty: Node, declared: PendingReturn) -> PendingReturn {
    match declared {
        PendingReturn::Path(scope, path) if ty.ty() == b"generic_type" => {
            PendingReturn::Generic(scope, path)
        }
        declared => declared,
    }
}

/// A type seen through references and the smart pointers a method call
/// dereferences: `&'a Foo`, `Box<Foo>`, `Rc<Foo>`, `Arc<Foo>` and
/// `Pin<&mut Foo>` are `Foo`. The path of each smart pointer read through
/// is added to `wrappers`.
fn held(mut ty: Node, src: &[u8], wrappers: &mut Vec<Vec<String>>) -> Option<Node> {
    for _ in 0..LIMIT {
        ty = match ty.ty() {
            b"reference_type" => ty.field(b"type")?,
            b"generic_type" => match segments(ty, src) {
                Some(path)
                    if matches!(
                        path.last().map(String::as_str),
                        Some("Box" | "Rc" | "Arc" | "Pin")
                    ) =>
                {
                    wrappers.push(path);
                    ty.field(b"type_arguments")?.children().into_iter().next()?
                }
                _ => return Some(ty),
            },
            _ => return Some(ty),
        };
    }
    None
}

/// Whether a declared type reaches the type a method call sees through a
/// `Box`, `Rc`, `Arc` or `Pin`, also inside the `Result` or `Option` that
/// `?` unwraps.
fn pointer(mut ty: Node, src: &[u8]) -> bool {
    for _ in 0..LIMIT {
        let path = (ty.ty() == b"generic_type")
            .then(|| segments(ty, src))
            .flatten();
        let next = match path.as_ref().and_then(|p| p.last()).map(String::as_str) {
            Some("Box" | "Rc" | "Arc" | "Pin") => return true,
            Some("Result" | "Option") => ty
                .field(b"type_arguments")
                .and_then(|args| args.children().into_iter().next()),
            _ if ty.ty() == b"reference_type" => ty.field(b"type"),
            _ => None,
        };
        match next {
            Some(n) => ty = n,
            None => return false,
        }
    }
    false
}

/// The associated types an `impl` declares, each with the type it names.
fn associated_types(n: Node, src: &[u8], cx: &Context) -> Vec<(String, PendingReturn)> {
    let Some(body) = n.field(b"body") else {
        return Vec::new();
    };
    let cx = Context {
        associated: Default::default(),
        ..cx.clone()
    };
    body.children()
        .into_iter()
        .filter(|c| c.ty() == b"type_item")
        .filter_map(|c| {
            let name = text(c.field(b"name")?, src)?;
            Some((name, declared_type(c.field(b"type")?, src, &cx)))
        })
        .collect()
}

/// The type parameter names a declaration binds.
fn type_parameters(n: Node, src: &[u8]) -> Vec<String> {
    let Some(params) = n.field(b"type_parameters") else {
        return Vec::new();
    };
    params
        .children()
        .into_iter()
        .filter_map(|p| match p.ty() {
            b"const_parameter" => p.field(b"name"),
            _ => parameter_name(p),
        })
        .filter_map(|name| text(name, src))
        .collect()
}

/// The name of a type parameter, also with bounds and a default type.
fn parameter_name(mut p: Node) -> Option<Node> {
    if p.ty() == b"optional_type_parameter" {
        p = p.field(b"name")?;
    }
    match p.ty() {
        b"type_identifier" => Some(p),
        b"constrained_type_parameter" => p.field(b"left"),
        b"type_parameter" => p.field(b"name"),
        _ => None,
    }
}

/// A method call whose receiver is a struct literal or an associated call.
fn chain(call: Node, src: &[u8], cx: &Context) -> Option<Pending> {
    let mut callee = call.field(b"function")?;
    if callee.ty() == b"generic_function" {
        callee = callee.field(b"function")?;
    }
    if callee.ty() != b"field_expression" {
        return None;
    }
    let method = callee
        .field(b"field")
        .filter(|f| f.ty() == b"field_identifier")?;
    let (name, at) = (raw_text(method, src)?, method.start()..method.end());
    let receiver = callee.field(b"value")?;
    let (path, built) = if receiver.ty() == b"field_expression"
        && receiver.field(b"value")?.ty() == b"self"
        && receiver.field(b"field")?.ty() == b"integer_literal"
    {
        let index = raw_text(receiver.field(b"field")?, src)?.parse().ok()?;
        (vec!["Self".to_owned()], Built::TupleField(index))
    } else {
        receiver_path(receiver, src)?
    };
    finish(path, built, name, at, callee.start()..callee.end(), cx)
}

/// What a `let` initializer starting at its first byte builds, as `chain`
/// reads a receiver, with the type scope its path resolves in. `.unwrap()`
/// or `.expect(..)` on an associated call unwraps it as `?` does.
fn let_value(value: Node, src: &[u8], cx: &Context) -> Option<(usize, usize, Vec<String>, Built)> {
    let unwrapped = value
        .field(b"function")
        .filter(|f| value.ty() == b"call_expression" && f.ty() == b"field_expression")
        .filter(|f| {
            f.field(b"field")
                .and_then(|m| raw_text(m, src))
                .is_some_and(|m| matches!(m.as_str(), "unwrap" | "expect"))
        })
        .and_then(|f| f.field(b"value"));
    let (path, built) = match unwrapped {
        Some(inner) => match receiver_path(inner, src)? {
            (path, Built::Call(function)) => (path, Built::Tried(function)),
            _ => return None,
        },
        None => receiver_path(value, src)?,
    };
    let (scope, segments) = type_scope(path, cx)?;
    Some((value.start(), scope, segments, built))
}

/// The type path of a struct literal or an associated call, and how it is
/// built. Parentheses and references do not change its type; `?` unwraps
/// the call it follows.
fn receiver_path(mut receiver: Node, src: &[u8]) -> Option<(Vec<String>, Built)> {
    let mut tried = false;
    loop {
        receiver = match receiver.ty() {
            b"parenthesized_expression" => receiver.children().into_iter().next()?,
            b"reference_expression" => receiver.field(b"value")?,
            b"try_expression" if !tried => {
                tried = true;
                receiver.children().into_iter().next()?
            }
            _ => break,
        };
    }
    let (path, built) = match receiver.ty() {
        b"struct_expression" => (segments(receiver.field(b"name")?, src)?, Built::Literal),
        b"call_expression" => {
            let mut function = receiver.field(b"function")?;
            if function.ty() == b"generic_function" {
                function = function.field(b"function")?;
            }
            if function.ty() != b"scoped_identifier" {
                return None;
            }
            let ty = segments(function.field(b"path")?, src)?;
            let associated = raw_text(function.field(b"name")?, src)?;
            (
                ty,
                if tried {
                    Built::Tried(associated)
                } else {
                    Built::Call(associated)
                },
            )
        }
        _ => return None,
    };
    if tried && built == Built::Literal {
        return None;
    }
    Some((path, built))
}

/// The scope a type spelled `path` resolves in, and the path to resolve:
/// `Self`, or a path whose last segment is a type name by the capitalised
/// convention.
fn type_scope(path: Vec<String>, cx: &Context) -> Option<(usize, Vec<String>)> {
    if path == ["Self"] {
        cx.self_path.clone()
    } else if !path.last().is_some_and(crate::unicode::capitalised) {
        // A lowercase segment names a module or a primitive, not a type
        // this repository declares by convention.
        None
    } else if cx.generics.contains(&path[0]) {
        // A type parameter, or its associated item, is never the declared
        // type of its name: kept with an empty path, so no pass binds it.
        Some((cx.scope, Vec::new()))
    } else {
        Some((cx.scope, path))
    }
}

#[derive(Clone)]
struct TraitBound {
    parameter: String,
    scope: usize,
    path: Vec<String>,
}

// A single positive bound can identify the declaration rustc records for
// T::f(). Additional constraints and associated-type paths stay unresolved.
fn inline_bounds(
    n: Node,
    src: &[u8],
    scope: usize,
    inherited: &[TraitBound],
) -> std::rc::Rc<Vec<TraitBound>> {
    let params = n.field(b"type_parameters");
    if (params.is_none() && inherited.is_empty())
        || n.children().into_iter().any(|c| c.ty() == b"where_clause")
    {
        return Default::default();
    }
    let mut out = inherited.to_vec();
    if let Some(params) = params {
        for param in params.children() {
            let Some(name) = param
                .field(b"left")
                .or_else(|| param.field(b"name"))
                .and_then(|t| text(t, src))
            else {
                continue;
            };
            let Some(bounds) = param
                .children()
                .into_iter()
                .find(|c| c.ty() == b"trait_bounds")
            else {
                continue;
            };
            let members = bounds.children();
            let [ty] = members.as_slice() else { continue };
            if let Some(path) = segments(*ty, src) {
                out.push(TraitBound {
                    parameter: name,
                    scope,
                    path,
                });
            }
        }
    }
    std::rc::Rc::new(out)
}

fn associated_call(
    n: Node,
    src: &[u8],
    cx: &Context,
    nonlocal_calls: &mut Vec<usize>,
) -> Option<(usize, Vec<String>, Range<usize>, String, bool)> {
    let mut callee = n.field(b"function")?;
    if callee.ty() == b"generic_function" {
        callee = callee.field(b"function")?;
    }
    if callee.ty() != b"scoped_identifier" {
        return None;
    }
    let receiver = segments(callee.field(b"path")?, src)?;
    let name = callee.field(b"name")?;
    let generic = cx.generics.contains(receiver.first()?);
    if generic {
        // Even when a bound is unknown or ambiguous, T::f cannot be
        // resolved by choosing an unrelated declaration by distance.
        nonlocal_calls.push(name.start());
    }
    let via_bound = generic && receiver.len() == 1;
    let (scope, path) = if via_bound {
        let bound = cx.bounds.iter().find(|b| b.parameter == receiver[0])?;
        (bound.scope, bound.path.clone())
    } else {
        type_scope(receiver, cx)?
    };
    Some((
        scope,
        path,
        name.start()..name.end(),
        raw_text(name, src)?,
        via_bound,
    ))
}

/// A chain whose receiver type is spelled `path`.
fn finish(
    path: Vec<String>,
    built: Built,
    name: String,
    method: Range<usize>,
    call: Range<usize>,
    cx: &Context,
) -> Option<Pending> {
    let (scope, segments) = type_scope(path, cx)?;
    Some(Pending {
        chain: Chain {
            method,
            factory: None,
            string_argument: false,
            name,
            call,
            // Set once the path is resolved.
            ty: Owner::Unknown,
            built,
            function: cx.function.clone(),
        },
        scope,
        segments,
    })
}

/// The chained calls among the tokens of one token tree, which the grammar
/// leaves unparsed. `Foo::new().bar()` there is the tokens `Foo` `::` `new`
/// `(..)` `.` `bar` `(..)`. Nested token trees are read on their own.
fn token_chains(tokens: &[Node], src: &[u8], cx: &Context, out: &mut Vec<Pending>) {
    for i in 2..tokens.len().saturating_sub(1) {
        let method = tokens[i];
        if method.ty() != b"identifier"
            || tokens[i - 1].ty() != b"."
            || !opens(tokens[i + 1], b'(', src)
        {
            continue;
        }
        let Some((start, path, built)) = token_receiver(&tokens[..i - 1], src) else {
            continue;
        };
        let (Some(name), call) = (raw_text(method, src), tokens[start].start()..method.end())
        else {
            continue;
        };
        if let Some(mut found) = finish(path, built, name, method.start()..method.end(), call, cx) {
            if let Built::Call(ref factory) = found.chain.built {
                if let Some(token) = i.checked_sub(3).and_then(|k| tokens.get(k)) {
                    if token.ty() == b"identifier"
                        && raw_text(*token, src).as_ref() == Some(factory)
                    {
                        found.chain.factory = Some(token.start()..token.end());
                        if factory == "try_from" {
                            let mut args = inside(tokens[i - 2]);
                            if args.last().is_some_and(|n| n.ty() == b",") {
                                args.pop();
                            }
                            found.chain.string_argument = matches!(args.as_slice(), [arg]
                                if arg.ty() == b"string_literal" && arg.text(src).starts_with(b"\""));
                        }
                    }
                }
            }
            out.push(found);
        }
    }
}

/// What one level of `token_receiver` finds at the end of its tokens.
enum Step {
    /// The receiver: its first token's index, its type path and how it is
    /// built.
    Found(usize, Vec<String>, Built),
    /// A parenthesized receiver whose opening token is at this index: its
    /// contents, without leading references, are read next.
    Inside(usize, Vec<Node>),
}

/// The struct literal or associated call that ends `tokens`, seen through
/// parentheses and references: the index of its first token, the path of
/// its type and how it is built. Only the contents of parentheses are
/// copied, never the tokens before the receiver.
fn token_receiver(tokens: &[Node], src: &[u8]) -> Option<(usize, Vec<String>, Built)> {
    let (outer, mut inner) = match receiver_step(tokens, src)? {
        Step::Found(start, ty, built) => return Some((start, ty, built)),
        Step::Inside(at, inner) => (at, inner),
    };
    for _ in 0..LIMIT {
        match receiver_step(&inner, src)? {
            // The receiver must fill the parentheses.
            Step::Found(start, ty, built) => return (start == 0).then_some((outer, ty, built)),
            Step::Inside(0, next) => inner = next,
            Step::Inside(..) => return None,
        }
    }
    None
}

fn receiver_step(tokens: &[Node], src: &[u8]) -> Option<Step> {
    let (&last, rest) = tokens.split_last()?;
    let end = rest.len();
    if opens(last, b'{', src) {
        let (start, segments) = token_path(rest, src)?;
        return bounded(tokens, start).then_some(Step::Found(start, segments, Built::Literal));
    }
    if !opens(last, b'(', src) {
        return None;
    }
    if end >= 3 && rest[end - 1].ty() == b"identifier" && rest[end - 2].ty() == b"::" {
        let (start, segments) = token_path(&rest[..end - 2], src)?;
        let associated = raw_text(rest[end - 1], src)?;
        return bounded(tokens, start).then_some(Step::Found(
            start,
            segments,
            Built::Call(associated),
        ));
    }
    // A parenthesized receiver, not the arguments of a call or of a macro
    // invocation.
    let invoked = end >= 2 && rest[end - 1].ty() == b"!" && rest[end - 2].ty() == b"identifier";
    if !bounded(tokens, end) || invoked {
        return None;
    }
    let mut next = inside(last);
    let skip = next
        .iter()
        .take_while(|t| matches!(t.ty(), b"&" | b"&&" | b"mutable_specifier"))
        .count();
    next.drain(..skip);
    Some(Step::Inside(end, next))
}

/// The path of identifiers joined by `::` that ends `tokens`, from an
/// optional `crate`, `self` or `super` head: the index of its first token
/// and its segments.
fn token_path(tokens: &[Node], src: &[u8]) -> Option<(usize, Vec<String>)> {
    let mut start = tokens.len().checked_sub(1)?;
    if tokens[start].ty() != b"identifier" {
        return None;
    }
    let mut segments = vec![text(tokens[start], src)?];
    while start >= 2 && tokens[start - 1].ty() == b"::" {
        let head = tokens[start - 2];
        match head.ty() {
            b"identifier" => segments.push(text(head, src)?),
            b"crate" | b"self" | b"super" => {
                segments.push(text(head, src)?);
                start -= 2;
                break;
            }
            _ => break,
        }
        start -= 2;
    }
    segments.reverse();
    Some((start, segments))
}

/// Whether the receiver starting at `start` is a whole operand: no member
/// access, path or call name runs into it from the left.
fn bounded(tokens: &[Node], start: usize) -> bool {
    start
        .checked_sub(1)
        .is_none_or(|i| !matches!(tokens[i].ty(), b"." | b"::" | b"identifier"))
}

/// The tokens of a token tree, without its delimiters.
fn inside(tree: Node) -> Vec<Node> {
    let mut tokens = tree.all_children();
    if tokens.len() < 2 {
        return Vec::new();
    }
    tokens.pop();
    tokens.remove(0);
    tokens
}

/// Whether `n` is a token tree opened by `delimiter`.
fn opens(n: Node, delimiter: u8, src: &[u8]) -> bool {
    n.ty() == b"token_tree" && src.get(n.start()) == Some(&delimiter)
}

/// The segments of a path: `Foo`, `Self`, `crate::item::Item`, `Foo<T>` or
/// `Foo::<T>`; one from the extern prelude (`::m::Foo`) starts with a `::`
/// segment. `None` for any other shape, such as a qualified `<T as Trait>`
/// path.
fn segments(n: Node, src: &[u8]) -> Option<Vec<String>> {
    let mut path = Vec::new();
    let mut n = n;
    for _ in 0..LIMIT {
        match n.ty() {
            b"identifier" | b"type_identifier" | b"crate" | b"self" | b"super" => {
                path.push(text(n, src)?);
                path.reverse();
                return Some(path);
            }
            b"scoped_identifier" | b"scoped_type_identifier" => {
                path.push(text(n.field(b"name")?, src)?);
                match n.field(b"path") {
                    Some(inner) => n = inner,
                    None => {
                        path.push("::".to_owned());
                        path.reverse();
                        return Some(path);
                    }
                }
            }
            b"generic_type" | b"generic_type_with_turbofish" => n = n.field(b"type")?,
            _ => return None,
        }
    }
    None
}

/// A type or path segment name as the tree reads it; a raw identifier
/// `r#name` is `name`.
fn text(n: Node, src: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(n.text(src)).ok()?;
    Some(name.strip_prefix("r#").unwrap_or(name).to_owned())
}

/// A method or function name exactly as written: a declaration keeps the
/// `r#` of a raw identifier in its symbol name, so a call does too.
fn raw_text(n: Node, src: &[u8]) -> Option<String> {
    std::str::from_utf8(n.text(src)).ok().map(str::to_owned)
}

#[test]
fn local_empty_macro_suppresses_receiver_fallback() {
    let source = r#"
pub struct Cup;
impl Cup {
    pub fn make() -> Cup { Cup }
    pub fn sip(&self) {}
}
pub fn outside() { dbg!(Cup::make().sip()); }
pub fn hidden() {
    macro_rules! dbg { ($v:expr) => {{}} }
    dbg!(Cup::make().sip());
}
pub fn mixed() {
    macro_rules! dbg { () => {{}}; ($v:expr) => {{ $v }} }
    dbg!(Cup::make().sip());
}
pub fn conditional() {
    #[cfg(any())]
    macro_rules! dbg { ($v:expr) => {{}} }
    dbg!(Cup::make().sip());
}
"#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![File {
            path: "lib.rs".into(),
            id: "file:lib.rs".into(),
            language: "Rust".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS" {
                calls.push((edge.from_id, edge.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(
        !calls.iter().any(|(from, _)| from.ends_with(":hidden")),
        "{calls:?}"
    );
    for name in [":outside", ":mixed", ":conditional"] {
        assert!(
            calls
                .iter()
                .any(|(from, to)| from.ends_with(name) && to.ends_with("Cup.sip")),
            "{calls:?}"
        );
    }
    assert!(
        calls
            .iter()
            .any(|(from, to)| from.ends_with(":outside") && to.ends_with("Cup.make")),
        "{calls:?}"
    );
}

#[test]
fn rust_associated_macro_calls_need_one_matching_impl() {
    let string = r#"impl TryFrom<&str> for State {
        type Error = ();
        fn try_from(value: &str) -> Result<Self, Self::Error> { Ok(State) }
    }"#;
    let character = r#"impl TryFrom<char> for State {
        type Error = ();
        fn try_from(value: char) -> Result<Self, Self::Error> { Ok(State) }
    }"#;
    let calls = r#"
        impl State {
            #[cfg(windows)] pub fn selected() -> Self { State }
            #[cfg(not(windows))] pub fn selected() -> Self { State }
            pub fn plain() -> Self { State }
            pub fn ready(&self) -> bool { true }
        }
        pub fn ordinary() { assert!(State::try_from("S").is_ok()); }
        pub fn variable(s: &str) { assert!(State::try_from(s).is_ok()); }
        pub fn platform() { assert!(State::selected().ready()); }
        pub fn control() { assert!(State::plain().ready()); }
    "#;
    for (first, second) in [(character, string), (string, character)] {
        let source = format!("pub struct State;\n{first}\n{second}\n{calls}");
        let mut inv = crate::model::Inventory {
            full: true,
            files: vec![File {
                path: "lib.rs".into(),
                id: "file:lib.rs".into(),
                language: "Rust".into(),
                content: source.into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let target = inv.files[0]
            .symbols
            .iter()
            .find(|s| s.name == "try_from" && s.signature.contains("&str"))
            .expect("string conversion")
            .id
            .clone();
        let mut edges = Vec::new();
        crate::next::link::resolve_with_sites(
            &mut inv,
            |edge| {
                if edge.kind == "CALLS" && edge.resolution == "type_inferred" {
                    edges.push((edge.from_id, edge.to_id));
                }
            },
            None,
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let targets: Vec<_> = edges
            .iter()
            .filter(|(_, to)| to.contains("State.try_from"))
            .collect();
        assert!(
            matches!(targets.as_slice(), [(from, to)] if from.ends_with(":ordinary") && *to == target),
            "{edges:?}"
        );
        assert!(
            !edges.iter().any(|(_, to)| to.contains("State.selected")),
            "{edges:?}"
        );
        assert!(
            edges
                .iter()
                .any(|(from, to)| from.ends_with(":control") && to.ends_with("State.plain")),
            "{edges:?}"
        );
    }
}
