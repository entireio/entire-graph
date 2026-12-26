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
//! own module path is known. Only names, module paths and byte ranges leave
//! the tree.
use super::*;
use std::collections::HashMap;
use std::ops::Range;

/// Standard macros whose arguments are expressions that run where the macro
/// is invoked. The tokens of any other macro, and the body of a
/// `macro_rules!` definition, are never read as calls: what a macro does
/// with its tokens is not in the tree. `matches!` evaluates only its
/// scrutinee, the tokens before its first top-level comma.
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
}

/// A type a path names, as far as the file it is written in can tell.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TypeRef {
    /// Declared in this file under `name`; its declaration ends at `end`.
    Here { name: String, end: usize },
    /// Declared in another file of this crate under `name`. `module` is
    /// the crate (the directory holding its `src/`) and the module path from
    /// the crate root. `exact` when only a type at that path will do: the
    /// name came through a glob import, which a namesake elsewhere, from
    /// another crate or the prelude, could also have supplied.
    Elsewhere {
        name: String,
        module: (String, Vec<String>),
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

/// The type a function item declares it returns.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Returns {
    /// `Self` (or `&Self`): the type of the enclosing `impl`.
    SelfType,
    /// A declared type, read through references and generic arguments:
    /// `crate::m::Foo`, `&Foo` or `Foo<T>`.
    Named(TypeRef),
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
    /// Where each type declared in a module (not in a block) ends, and the
    /// path of inline modules around it, ordered by end.
    declared: Vec<(usize, Vec<String>)>,
    /// The crate of this file and its module path, when the file's path
    /// tells them.
    module: Option<(String, Vec<String>)>,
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

    /// The crate and module path of the type whose declaration ends at
    /// `end`, when the file's path tells the crate.
    pub(crate) fn module_of(&self, end: usize) -> Option<(&str, Vec<String>)> {
        let (krate, file) = self.module.as_ref()?;
        let i = self.declared.binary_search_by_key(&end, |(e, _)| *e).ok()?;
        let mut path = file.clone();
        path.extend(self.declared[i].1.iter().cloned());
        Some((krate, path))
    }

    /// Whether offset `at` lies in a token tree whose tokens are not read.
    pub(crate) fn unread_at(&self, at: usize) -> bool {
        let i = self.unread.partition_point(|r| r.start <= at);
        i > 0 && self.unread[i - 1].contains(&at)
    }
}

/// The crate (the directory holding `src/`) and module path a file's path
/// gives it: `src/lib.rs` and `src/main.rs` are the crate root,
/// `src/a/b.rs` and `src/a/b/mod.rs` the module `a::b`. A binary under
/// `src/bin/` is a crate root of its own. `None` for any other layout.
fn file_module(path: &str) -> Option<(String, Vec<String>)> {
    let (krate, rest) = match path.rfind("/src/") {
        Some(i) => (&path[..i + 5], &path[i + 5..]),
        None => match path.strip_prefix("src/") {
            Some(rest) => ("src/", rest),
            // A crate root outside the `src/` layout.
            None => {
                let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
                return matches!(file, "lib.rs" | "main.rs")
                    .then(|| (format!("{dir}/"), Vec::new()));
            }
        },
    };
    let stem = rest.strip_suffix(".rs")?;
    if let Some(bin) = stem.strip_prefix("bin/") {
        return (!bin.contains('/') || bin.ends_with("/main"))
            .then(|| (format!("{krate}{stem}"), Vec::new()));
    }
    if matches!(stem, "lib" | "main") {
        return Some((krate.to_owned(), Vec::new()));
    }
    let mut segments: Vec<String> = stem.split('/').map(str::to_owned).collect();
    if segments.last().is_some_and(|s| s == "mod") {
        segments.pop();
    }
    segments
        .iter()
        .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then(|| (krate.to_owned(), segments))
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
    /// For a module: the inline modules from the file's top to it.
    path: Vec<String>,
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
    /// A module of this crate outside this file, by its path from the
    /// crate root.
    Outside(Vec<String>),
    Unknown,
}

/// Recursion bound for `use` declarations that lead through one another.
const MAX_DEPTH: u8 = 8;

/// Resolution steps one path may take; past them it names nothing. `use`
/// aliases that lead through one another could otherwise take time
/// exponential in their depth.
const MAX_STEPS: u32 = 512;

struct Scopes {
    scopes: Vec<Scope>,
    module: Option<(String, Vec<String>)>,
    steps: std::cell::Cell<u32>,
}

impl Scopes {
    fn new_scope(&mut self, parent: usize, module_name: Option<String>) -> usize {
        let id = self.scopes.len();
        let (module, path) = match module_name {
            Some(name) => {
                let mut path = self.scopes[self.scopes[parent].module].path.clone();
                path.push(name);
                (id, path)
            }
            None => (self.scopes[parent].module, Vec::new()),
        };
        self.scopes.push(Scope {
            parent: Some(parent),
            module,
            path,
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

    /// The type a path written in `scope` names.
    fn type_at(&self, scope: usize, segments: &[String]) -> Option<TypeRef> {
        self.steps.set(0);
        match self.resolve(scope, segments, 0, true) {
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
        let mut at = match head.as_str() {
            "crate" if self.module.is_some() => self.outside(Vec::new()),
            "crate" => Found::Unknown,
            "self" => Found::Module(self.scopes[scope].module),
            "super" => self.parent(self.scopes[scope].module),
            // `Self::Item` is an associated item, never a module.
            "Self" => Found::Unknown,
            name => self.lookup(scope, name, rest.is_empty(), depth, globs),
        };
        for (i, segment) in rest.iter().enumerate() {
            let last = i + 1 == rest.len();
            at = match (at, segment.as_str()) {
                (Found::Module(m), "super") => self.parent(m),
                (Found::Outside(path), "super") if !path.is_empty() => {
                    self.outside(path[..path.len() - 1].to_vec())
                }
                (at @ (Found::Module(_) | Found::Outside(_)), "self") => at,
                (Found::Module(m), _) => self
                    .member(m, segment, depth, globs)
                    .unwrap_or(Found::Unknown),
                (Found::Outside(path), _) => self.step_outside(path, segment, last),
                // A type's associated item, or nothing the tree can tell.
                _ => Found::Unknown,
            };
        }
        at
    }

    /// `name` as the first segment of a path in `scope`: declared in the
    /// scope or an enclosing one up to its module, imported there, or
    /// brought in by a glob import from a module of this file. Otherwise a
    /// capitalised last segment names a type of another file only through
    /// the one glob import in scope that leads to a module of this crate;
    /// anything else (another crate, the prelude, a macro's output) names
    /// nothing the tree can tell.
    fn lookup(&self, scope: usize, name: &str, last: bool, depth: u8, globs: bool) -> Found {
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
        if !last || !globs || !crate::unicode::capitalised(name) {
            return Found::Unknown;
        }
        let mut modules = Vec::new();
        for &s in &chain {
            for glob in &self.scopes[s].globs {
                match self.resolve(s, glob, depth + 1, false) {
                    Found::Outside(path) => modules.push(path),
                    // Searched by `member`.
                    Found::Module(_) => {}
                    // Another crate's glob may supply the name.
                    _ => return Found::Unknown,
                }
            }
        }
        match (&self.module, modules.as_slice()) {
            (Some((krate, _)), [path]) => Found::Type(TypeRef::Elsewhere {
                name: name.to_owned(),
                module: (krate.clone(), path.clone()),
                exact: true,
            }),
            _ => Found::Unknown,
        }
    }

    /// `name` declared or imported directly in `scope`, or brought in by one
    /// of its glob imports from a module of this file.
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
                    Some((_, file)) => {
                        let mut path = file.clone();
                        path.extend(self.scopes[s.module].path.iter().cloned());
                        path.push(name.to_owned());
                        Found::Outside(path)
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
        let mut found =
            s.globs
                .iter()
                .filter_map(|glob| match self.resolve(scope, glob, depth + 1, false) {
                    Found::Module(m) if m != scope => self.member(m, name, depth + 1, false),
                    _ => None,
                });
        match (found.next(), found.next()) {
            (Some(one), None) => Some(one),
            (Some(_), Some(_)) => Some(Found::Unknown),
            _ => None,
        }
    }

    /// The module containing module scope `m`.
    fn parent(&self, m: usize) -> Found {
        match self.scopes[m].parent {
            Some(p) => Found::Module(self.scopes[p].module),
            None => match &self.module {
                Some((_, file)) if !file.is_empty() => {
                    self.outside(file[..file.len() - 1].to_vec())
                }
                _ => Found::Unknown,
            },
        }
    }

    /// The module of the crate at `path` from its root: a module of this
    /// file when the path leads into it.
    fn outside(&self, path: Vec<String>) -> Found {
        let Some((_, file)) = &self.module else {
            return Found::Unknown;
        };
        let Some(inner) = path.strip_prefix(file.as_slice()) else {
            return Found::Outside(path);
        };
        let mut m = 0;
        for segment in inner {
            match self.scopes[m].items.get(segment) {
                Some(Item::Inline(next)) => m = *next,
                Some(Item::File) => return Found::Outside(path),
                _ => return Found::Unknown,
            }
        }
        Found::Module(m)
    }

    fn step_outside(&self, mut path: Vec<String>, segment: &str, last: bool) -> Found {
        if !crate::unicode::capitalised(segment) {
            path.push(segment.to_owned());
            return self.outside(path);
        }
        match (&self.module, last) {
            (Some((krate, _)), true) => Found::Type(TypeRef::Elsewhere {
                name: segment.to_owned(),
                module: (krate.clone(), path),
                exact: false,
            }),
            _ => Found::Unknown,
        }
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
}

/// The facts of one Rust file.
pub(crate) fn facts(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Facts, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let src = source.as_bytes();
    let mut scopes = Scopes {
        scopes: vec![Scope::default()],
        module: file_module(&file.path),
        steps: Default::default(),
    };
    let mut pending = Vec::new();
    let mut returns = Vec::new();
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
        },
    )];
    while let Some((n, mut cx)) = walk.pop() {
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
                    uses(argument, src, Vec::new(), &mut s.uses, &mut s.globs);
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
            b"macro_definition" => {
                if let Some(name) = n.field(b"name").and_then(|t| text(t, src)) {
                    defined_macros.push(name);
                }
                unread.push(n.start()..n.end());
                descend = false;
            }
            b"macro_invocation" => {
                if let Some(args) = n.children().into_iter().find(|c| c.ty() == b"token_tree") {
                    macros.push((macro_name(n, src), args, cx.clone()));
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
            walk.push((child, cx));
        }
    }
    // A macro defined or imported in this file under a standard name may
    // do anything with its tokens.
    // `use std::panic;` imports the module, which leaves the macro alone.
    let shadowed = |name: &str| {
        defined_macros.iter().any(|m| m == name)
            || scopes.scopes.iter().any(|s| {
                s.uses.get(name).is_some_and(|path| {
                    !path.as_ref().is_some_and(|p| {
                        p.len() == 2 && STANDARD_CRATES.contains(&p[0].as_str()) && p[1] == name
                    })
                })
            })
    };
    for (name, args, cx) in macros {
        match name {
            Some(name) if !shadowed(&name) => {
                let tokens = inside(args);
                let tokens = if name == "matches" {
                    scrutinee(&tokens)
                } else {
                    &tokens[..]
                };
                evaluated(tokens, src, &cx, &shadowed, &mut pending, &mut unread);
            }
            _ => unread.push(args.start()..args.end()),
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
    out.returns = returns
        .into_iter()
        .map(|(range, declared)| {
            let declared = match declared {
                PendingReturn::SelfType => Returns::SelfType,
                PendingReturn::Path(scope, path) => scopes
                    .type_at(scope, &path)
                    .map_or(Returns::Unknown, Returns::Named),
                PendingReturn::Unknown => Returns::Unknown,
            };
            (range, declared)
        })
        .collect();
    for (i, s) in scopes.scopes.iter().enumerate() {
        if s.module != i {
            continue;
        }
        for item in s.items.values() {
            if let Item::Type(end) = item {
                out.declared.push((*end, s.path.clone()));
            }
        }
    }
    out.module = scopes.module;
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
/// glob imports. `prefix` is the path of an enclosing `a::{...}` list.
fn uses(
    n: Node,
    src: &[u8],
    prefix: Vec<String>,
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
    match n.ty() {
        b"use_as_clause" => {
            let (Some(path), Some(alias)) = (
                n.field(b"path").and_then(|p| segments(p, src)),
                n.field(b"alias").and_then(|a| text(a, src)),
            ) else {
                return;
            };
            if alias != "_" {
                import(alias, [prefix, path].concat());
            }
        }
        b"scoped_use_list" => {
            let mut prefix = prefix;
            if let Some(path) = n.field(b"path") {
                let Some(path) = segments(path, src) else {
                    return;
                };
                prefix.extend(path);
            }
            if let Some(list) = n.field(b"list") {
                uses(list, src, prefix, names, globs);
            }
        }
        b"use_list" => {
            for item in n.children() {
                uses(item, src, prefix.clone(), names, globs);
            }
        }
        b"use_wildcard" => {
            let mut path = prefix;
            if let Some(inner) = n.children().into_iter().next() {
                let Some(inner) = segments(inner, src) else {
                    return;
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
                return;
            };
            let name = path[path.len() - 1].clone();
            if !matches!(name.as_str(), "self" | "super" | "crate") {
                import(name, [prefix, path].concat());
            }
        }
    }
}

/// A macro invocation's name when it is one of `EVALUATING_MACROS`, called
/// bare or through a standard crate.
fn macro_name(n: Node, src: &[u8]) -> Option<String> {
    let name = n.field(b"macro")?;
    let path = segments(name, src)?;
    let (last, qualifier) = path.split_last()?;
    let standard = match qualifier {
        [] => true,
        [krate] => STANDARD_CRATES.contains(&krate.as_str()),
        _ => false,
    };
    (standard && EVALUATING_MACROS.contains(&last.as_str())).then(|| last.clone())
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
/// its nested token trees, except the arguments of a macro inside it that is
/// not itself evaluating and of an attribute.
fn evaluated(
    tokens: &[Node],
    src: &[u8],
    cx: &Context,
    shadowed: &dyn Fn(&str) -> bool,
    out: &mut Vec<Pending>,
    unread: &mut Vec<Range<usize>>,
) {
    token_chains(tokens, src, cx, out);
    for (i, tree) in tokens.iter().enumerate() {
        if tree.ty() != b"token_tree" {
            continue;
        }
        let before = |back: usize| i.checked_sub(back).map(|j| tokens[j].ty());
        let attribute = matches!(before(1), Some(b"#")) || matches!(before(2), Some(b"#"));
        // `name!(..)`; a `!` after anything else negates.
        let invoked = (before(1) == Some(b"!") && before(2) == Some(b"identifier")).then(|| {
            // A qualified macro inside the tokens is not followed.
            let qualified = before(3) == Some(b"::");
            text(tokens[i - 2], src)
                .filter(|n| !qualified && !shadowed(n) && EVALUATING_MACROS.contains(&n.as_str()))
        });
        let inner = inside(*tree);
        match invoked {
            _ if attribute => unread.push(tree.start()..tree.end()),
            Some(None) => unread.push(tree.start()..tree.end()),
            Some(Some(name)) if name == "matches" => {
                evaluated(scrutinee(&inner), src, cx, shadowed, out, unread)
            }
            _ => evaluated(&inner, src, cx, shadowed, out, unread),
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
    let Some(mut ty) = function.field(b"return_type") else {
        return PendingReturn::Unknown;
    };
    while ty.ty() == b"reference_type" {
        let Some(inner) = ty.field(b"type") else {
            return PendingReturn::Unknown;
        };
        ty = inner;
    }
    let Some(path) = segments(ty, src) else {
        return PendingReturn::Unknown;
    };
    if path == ["Self"] {
        return PendingReturn::SelfType;
    }
    // `T` and `T::Output` name a type parameter or its associated type.
    if generics.contains(&path[0]) {
        return PendingReturn::Unknown;
    }
    PendingReturn::Path(scope, path)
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
    let mut receiver = callee.field(b"value")?;
    // Parentheses and references do not change the receiver's type.
    loop {
        receiver = match receiver.ty() {
            b"parenthesized_expression" => receiver.children().into_iter().next()?,
            b"reference_expression" => receiver.field(b"value")?,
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
            let associated = function.field(b"name")?;
            (ty, Built::Call(text(associated, src)?))
        }
        _ => return None,
    };
    finish(
        path,
        built,
        text(method, src)?,
        method.start()..method.end(),
        callee.start()..callee.end(),
        cx,
    )
}

/// A chain whose receiver type is spelled `path`: `Self`, or a path whose
/// last segment is a type name by the capitalised convention.
fn finish(
    path: Vec<String>,
    built: Built,
    name: String,
    method: Range<usize>,
    call: Range<usize>,
    cx: &Context,
) -> Option<Pending> {
    let (scope, segments) = if path == ["Self"] {
        cx.self_path.clone()?
    } else if !path.last().is_some_and(crate::unicode::capitalised) {
        // A lowercase segment names a module or a primitive, not a type
        // this repository declares by convention.
        return None;
    } else if cx.generics.contains(&path[0]) {
        // A type parameter, or its associated item, names no declared
        // type: the chain is kept, with no type, so no pass binds it.
        (cx.scope, Vec::new())
    } else {
        (cx.scope, path)
    };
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
        let (Some(name), call) = (text(method, src), tokens[start].start()..method.end()) else {
            continue;
        };
        if let Some(found) = finish(path, built, name, method.start()..method.end(), call, cx) {
            out.push(found);
        }
    }
}

/// The struct literal or associated call that ends `tokens`, seen through
/// parentheses and references: the index of its first token, the path of
/// its type and how it is built.
fn token_receiver(tokens: &[Node], src: &[u8]) -> Option<(usize, Vec<String>, Built)> {
    let (&last, rest) = tokens.split_last()?;
    let end = rest.len();
    if opens(last, b'{', src) {
        let (start, segments) = token_path(rest, src)?;
        return bounded(tokens, start).then_some((start, segments, Built::Literal));
    }
    if !opens(last, b'(', src) {
        return None;
    }
    if end >= 3 && rest[end - 1].ty() == b"identifier" && rest[end - 2].ty() == b"::" {
        let (start, segments) = token_path(&rest[..end - 2], src)?;
        let associated = text(rest[end - 1], src)?;
        return bounded(tokens, start).then_some((start, segments, Built::Call(associated)));
    }
    // A parenthesized receiver, not the arguments of a call.
    if !bounded(tokens, end) {
        return None;
    }
    let mut inner = inside(last);
    while inner
        .first()
        .is_some_and(|t| matches!(t.ty(), b"&" | b"&&" | b"mutable_specifier"))
    {
        inner.remove(0);
    }
    let (start, ty, built) = token_receiver(&inner, src)?;
    (start == 0).then_some((end, ty, built))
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
/// `Foo::<T>`. `None` for any other shape, such as a qualified
/// `<T as Trait>` path or one from the extern prelude (`::m::Foo`).
fn segments(n: Node, src: &[u8]) -> Option<Vec<String>> {
    match n.ty() {
        b"identifier" | b"type_identifier" | b"crate" | b"self" | b"super" => {
            Some(vec![text(n, src)?])
        }
        b"scoped_identifier" | b"scoped_type_identifier" => {
            let mut path = segments(n.field(b"path")?, src)?;
            path.push(text(n.field(b"name")?, src)?);
            Some(path)
        }
        b"generic_type" | b"generic_type_with_turbofish" => segments(n.field(b"type")?, src),
        _ => None,
    }
}

fn text(n: Node, src: &[u8]) -> Option<String> {
    std::str::from_utf8(n.text(src)).ok().map(str::to_owned)
}

#[cfg(test)]
#[path = "rust_receivers_tests.rs"]
mod tests;
