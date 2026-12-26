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
use std::collections::HashMap;
use std::ops::Range;

/// Standard macros whose arguments are expressions that run where the macro
/// is invoked. The tokens of any other macro, and the body of a
/// `macro_rules!` definition, are never read as calls: what a macro does
/// with its tokens is not in the tree. `matches!` evaluates only its
/// scrutinee, the tokens before its first top-level comma. An invocation
/// names the standard macro when it is called bare and the file neither
/// defines nor imports a macro of that name, or through `std`, `core` or
/// `alloc` when the file declares no module of that name (`::std::` always).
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

/// The crates whose macros `EVALUATING_MACROS` names, for a qualified
/// invocation such as `std::println!`.
const STANDARD_CRATES: &[&str] = &["std", "core", "alloc"];

/// How the receiver is built.
#[derive(Debug, PartialEq)]
pub(crate) enum Built {
    /// A struct literal of the type: the receiver is that type.
    Literal,
    /// A call of the type's associated function of this name: the receiver
    /// is whatever that function returns.
    Call(String),
    /// The same call unwrapped by `?`: the receiver is the type its
    /// declared `Result` or `Option` holds.
    Tried(String),
}

/// The crate a path that leaves the file starts from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Root {
    /// The crate of the file, `crate::`.
    Own,
    /// A first segment that names nothing declared or imported in the file:
    /// another crate by that name, if any.
    Crate(String),
}

/// A type a path names, as far as the file it is written in can tell.
#[derive(Clone, Debug, PartialEq)]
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
}

#[derive(Debug, PartialEq)]
pub(crate) struct Chain {
    /// The name of the called method.
    pub method: Range<usize>,
    /// The method's name as the tree reads it.
    pub name: String,
    /// The receiver and method name, `Foo::new().bar`, for evidence.
    pub call: Range<usize>,
    /// The type the receiver is built from. For `Self`, the type of the
    /// enclosing `impl`. `None` when the path names no type the tree can
    /// tell: the call then gets no edge from any pass.
    pub ty: Option<TypeRef>,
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
    pub ty: Option<TypeRef>,
    pub built: Built,
}

/// The type a function item declares it returns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Returns {
    /// `Self` (or `&Self`): the type of the enclosing `impl`.
    SelfType,
    /// A declared type, read through references and generic arguments:
    /// `crate::m::Foo`, `&Foo` or `Foo<T>`.
    Named(TypeRef),
    /// `Result<T, E>` or `Option<T>`, under any path or alias of that name:
    /// what `T` is once `?`, `.unwrap()` or `.expect(..)` unwraps the value,
    /// and nothing before. `?`
    /// unwraps only those two of the types it applies to that are spelled
    /// so, and an alias such as `io::Result<T>` keeps `T` first.
    Tried(Box<Returns>),
    /// No return type, or one that names no declared type the tree can
    /// tell: `impl Trait`, a tuple, an associated type such as
    /// `Self::Item` or `T::Output`, a type parameter, a type alias, a path
    /// that names more than one type, or the future an `async fn` returns.
    Unknown,
}

/// The chained calls and the function items' return types of one Rust file.
#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// Ordered by the method name's offset.
    pub chains: Vec<Chain>,
    /// The token trees whose tokens are not read as calls: the arguments of
    /// any macro outside `EVALUATING_MACROS`, and `macro_rules!` bodies.
    /// Ordered by start; nested ones are left out.
    pub unread: Vec<Range<usize>>,
    /// Each function item's byte range and declared return type, ordered by
    /// start.
    returns: Vec<(Range<usize>, Returns)>,
    /// Each `let` initializer built as a chain's receiver is, by where it
    /// starts, ordered.
    bound: Vec<(usize, Bound)>,
    /// Where each type declared in a module (not in a block) ends, and the
    /// path of inline modules around it, ordered by end.
    declared: Vec<(usize, Vec<String>)>,
}

impl Facts {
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

impl Scopes<'_> {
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

    fn declare(&mut self, scope: usize, name: String, item: Item) {
        self.scopes[scope]
            .items
            .entry(name)
            .and_modify(|i| *i = Item::Ambiguous)
            .or_insert(item);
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
                Found::Module(m) => found.extend(self.member(m, name, depth + 1, false)),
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
            _ => Some(Found::Unknown),
        }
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
enum PendingReturn {
    SelfType,
    Path(usize, Vec<String>),
    Tried(Box<PendingReturn>),
    Unknown,
}

/// What the walk carries down to a node.
#[derive(Clone)]
struct Context {
    /// What `Self` names: `None` outside an `impl`, inside a trait or an
    /// `impl` of no plain type path or of a type parameter, and in a
    /// function item nested in a body.
    self_path: SelfPath,
    /// The type parameters in scope.
    generics: Vec<String>,
    /// Whether the node sits directly in an `impl` or trait body, where a
    /// function item keeps that `Self`.
    items: bool,
    /// The innermost function item around the node.
    function: Option<Range<usize>>,
    scope: usize,
    /// How deep the node is in the tree.
    depth: u32,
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
    let tree = receiver_tree(file, source, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let src = source.as_bytes();
    let mut scopes = Scopes {
        scopes: vec![Scope::default()],
        module,
        workspace,
        steps: Default::default(),
    };
    let mut pending = Vec::new();
    let mut returns = Vec::new();
    let mut bound = Vec::new();
    let mut macros = Vec::new();
    let mut defined_macros = Vec::new();
    let mut unread = Vec::new();
    let mut walk = vec![(
        root,
        Context {
            self_path: None,
            generics: Vec::new(),
            items: false,
            function: None,
            scope: 0,
            depth: 0,
        },
    )];
    while let Some((n, mut cx)) = walk.pop() {
        // The tree reads nothing past the walk limit.
        if cx.depth >= LIMIT {
            continue;
        }
        let mut inner_items = false;
        let mut descend = true;
        match n.ty() {
            b"impl_item" => {
                cx.generics = type_parameters(n, src);
                cx.self_path = n
                    .field(b"type")
                    .and_then(|t| segments(t, src))
                    .filter(|s| s != &["Self"] && !cx.generics.contains(&s[0]))
                    .map(|s| (cx.scope, s));
            }
            b"trait_item" => {
                cx.self_path = None;
                cx.generics = type_parameters(n, src);
                declare_type(&mut scopes, cx.scope, n, src, Item::Type(n.end()));
            }
            b"struct_item" | b"enum_item" | b"union_item" => {
                declare_type(&mut scopes, cx.scope, n, src, Item::Type(n.end()));
            }
            b"type_item" => declare_type(&mut scopes, cx.scope, n, src, Item::Alias),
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
            b"block" => cx.scope = scopes.new_scope(cx.scope, None),
            b"use_declaration" => {
                if let Some(argument) = n.field(b"argument") {
                    let s = &mut scopes.scopes[cx.scope];
                    uses(argument, src, &mut s.uses, &mut s.globs);
                }
                descend = false;
            }
            b"declaration_list" => inner_items = cx.items,
            b"function_item" => {
                if !cx.items {
                    cx.self_path = None;
                    cx.generics.clear();
                }
                cx.function = Some(n.start()..n.end());
                cx.generics.extend(type_parameters(n, src));
                let declared = return_type(n, src, &cx.generics, cx.scope);
                returns.push((n.start()..n.end(), declared));
            }
            b"call_expression" => {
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
                    defined_macros.push(name);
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
        scopes: &scopes,
    };
    for (path, args, cx) in macros {
        match path.as_deref().and_then(|p| standard.name(p)) {
            Some(name) => {
                let tokens = inside(args);
                let tokens = if name == "matches" {
                    scrutinee(&tokens).to_vec()
                } else {
                    tokens
                };
                evaluated(tokens, src, &cx, &standard, &mut pending, &mut unread);
            }
            None => unread.push(args.start()..args.end()),
        }
    }
    let mut out = Facts::default();
    for Pending {
        mut chain,
        scope,
        segments,
    } in pending
    {
        chain.ty = scopes.type_at(scope, &segments);
        out.chains.push(chain);
    }
    out.bound = bound
        .into_iter()
        .map(|(start, scope, segments, built)| {
            let ty = scopes.type_at(scope, &segments);
            (start, Bound { ty, built })
        })
        .collect();
    out.bound.sort_unstable_by_key(|(start, _)| *start);
    let resolve = |declared: PendingReturn| match declared {
        PendingReturn::SelfType => Returns::SelfType,
        PendingReturn::Path(scope, path) => scopes
            .type_at(scope, &path)
            .map_or(Returns::Unknown, Returns::Named),
        PendingReturn::Tried(inner) => Returns::Tried(Box::new(match *inner {
            PendingReturn::SelfType => Returns::SelfType,
            PendingReturn::Path(scope, path) => scopes
                .type_at(scope, &path)
                .map_or(Returns::Unknown, Returns::Named),
            _ => Returns::Unknown,
        })),
        PendingReturn::Unknown => Returns::Unknown,
    };
    out.returns = returns
        .into_iter()
        .map(|(range, declared)| (range, resolve(declared)))
        .collect();
    for (i, s) in scopes.scopes.iter().enumerate() {
        if s.module != i {
            continue;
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
    out.returns.sort_unstable_by_key(|(r, _)| r.start);
    out.declared.sort_unstable_by_key(|(end, _)| *end);
    unread.sort_unstable_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    for r in unread {
        if out.unread.last().is_none_or(|last| r.start >= last.end) {
            out.unread.push(r);
        }
    }
    Ok(out)
}

fn declare_type(scopes: &mut Scopes, scope: usize, n: Node, src: &[u8], item: Item) {
    if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
        scopes.declare(scope, name, item);
    }
}

/// The names one `use` declaration imports, each with its path, and its
/// glob imports. A list nested deeper than `LIMIT` is not read.
fn uses(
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

/// Which macro invocations of a file name a standard macro of
/// `EVALUATING_MACROS`: the one table both the tree pass and the guard on
/// the older chain pass read.
struct Standard<'s> {
    /// The names `macro_rules!` defines anywhere in the file.
    defined: Vec<String>,
    scopes: &'s Scopes<'s>,
}

impl Standard<'_> {
    /// The standard macro an invocation's path names, if any.
    fn name<'p>(&self, path: &'p [String]) -> Option<&'p str> {
        let (absolute, path) = match path.split_first() {
            Some((head, rest)) if head == "::" => (true, rest),
            _ => (false, path),
        };
        let (name, qualifier) = path.split_last()?;
        let standard = match qualifier {
            // `use std::panic;` imports the module, and `use std::println;`
            // the macro itself, which leave the macro alone.
            [] => {
                !absolute
                    && !self.defined.contains(name)
                    && !self.scopes.scopes.iter().any(|s| {
                        s.uses.get(name).is_some_and(|path| {
                            !path.as_ref().is_some_and(|p| {
                                p.len() == 2
                                    && STANDARD_CRATES.contains(&p[0].as_str())
                                    && p[1] == *name
                            })
                        })
                    })
            }
            [krate] => {
                STANDARD_CRATES.contains(&krate.as_str())
                    && (absolute
                        || !self
                            .scopes
                            .scopes
                            .iter()
                            .any(|s| s.items.contains_key(krate) || s.uses.contains_key(krate)))
            }
            _ => false,
        };
        (standard && EVALUATING_MACROS.contains(&name.as_str())).then_some(name.as_str())
    }
}

/// The tokens of `matches!` before its first comma: the scrutinee.
fn scrutinee(tokens: &[Node]) -> &[Node] {
    let end = tokens
        .iter()
        .position(|t| t.ty() == b",")
        .unwrap_or(tokens.len());
    &tokens[..end]
}

/// The chains among the tokens of an evaluating macro's arguments, and in
/// its nested token trees, except the arguments of a macro inside it that
/// names no standard evaluating macro and of an attribute, which are
/// unread. Token trees nested deeper than `LIMIT` are not read.
fn evaluated(
    tokens: Vec<Node>,
    src: &[u8],
    cx: &Context,
    standard: &Standard<'_>,
    out: &mut Vec<Pending>,
    unread: &mut Vec<Range<usize>>,
) {
    let mut stack = vec![(tokens, cx.depth)];
    while let Some((tokens, depth)) = stack.pop() {
        token_chains(&tokens, src, cx, out);
        for (i, tree) in tokens.iter().enumerate() {
            if tree.ty() != b"token_tree" {
                continue;
            }
            let before = |back: usize| i.checked_sub(back).map(|j| tokens[j].ty());
            let attribute = matches!(before(1), Some(b"#")) || matches!(before(2), Some(b"#"));
            // `path!(..)`; a `!` after anything else negates.
            let invoked = (before(1) == Some(b"!"))
                .then(|| token_path(&tokens[..i - 1], src))
                .flatten()
                .map(|(start, mut path)| {
                    if start > 0 && tokens[start - 1].ty() == b"::" {
                        path.insert(0, "::".to_owned());
                    }
                    standard.name(&path).map(str::to_owned)
                });
            if attribute || matches!(invoked, Some(None)) {
                unread.push(tree.start()..tree.end());
                continue;
            }
            if depth + 1 >= LIMIT {
                continue;
            }
            let inner = inside(*tree);
            let inner = match invoked {
                Some(Some(name)) if name == "matches" => scrutinee(&inner).to_vec(),
                _ => inner,
            };
            stack.push((inner, depth + 1));
        }
    }
}

/// The type a function item declares it returns. A reference returns the
/// referenced type: a method call sees through it.
fn return_type(function: Node, src: &[u8], generics: &[String], scope: usize) -> PendingReturn {
    // An `async fn` returns a future of its declared type.
    let asynchronous = function.children().into_iter().any(|c| {
        c.ty() == b"function_modifiers" && c.all_children().iter().any(|m| m.ty() == b"async")
    });
    if asynchronous {
        return PendingReturn::Unknown;
    }
    let Some(ty) = function.field(b"return_type") else {
        return PendingReturn::Unknown;
    };
    let declared = |ty: Node| {
        let ty = dereferenced(ty)?;
        let path = segments(ty, src)?;
        Some((ty, path))
    };
    let Some((ty, path)) = declared(ty) else {
        return PendingReturn::Unknown;
    };
    let named = |path: Vec<String>| {
        if path == ["Self"] {
            PendingReturn::SelfType
        } else if generics.contains(&path[0]) {
            // `T` and `T::Output` name a type parameter or its associated
            // type.
            PendingReturn::Unknown
        } else {
            PendingReturn::Path(scope, path)
        }
    };
    if ty.ty() == b"generic_type"
        && matches!(path.last().map(String::as_str), Some("Result" | "Option"))
    {
        let held = ty
            .field(b"type_arguments")
            .and_then(|args| args.children().into_iter().next())
            .and_then(declared);
        return PendingReturn::Tried(Box::new(
            held.map_or(PendingReturn::Unknown, |(_, p)| named(p)),
        ));
    }
    named(path)
}

/// A type seen through references: `&'a Foo` is `Foo`.
fn dereferenced(mut ty: Node) -> Option<Node> {
    for _ in 0..LIMIT {
        if ty.ty() != b"reference_type" {
            return Some(ty);
        }
        ty = ty.field(b"type")?;
    }
    None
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
            b"type_identifier" => Some(p),
            b"constrained_type_parameter" => p.field(b"left"),
            b"type_parameter" | b"optional_type_parameter" | b"const_parameter" => p.field(b"name"),
            _ => None,
        })
        .filter_map(|name| text(name, src))
        .collect()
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
    let (path, built) = receiver_path(callee.field(b"value")?, src)?;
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
        // A type parameter, or its associated item, names no declared
        // type: kept with no type, so no pass binds it.
        Some((cx.scope, Vec::new()))
    } else {
        Some((cx.scope, path))
    }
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
            name,
            call,
            // Set once the path is resolved.
            ty: None,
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
        if let Some(found) = finish(path, built, name, method.start()..method.end(), call, cx) {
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

#[cfg(test)]
#[path = "rust_receivers_tests.rs"]
mod tests;
