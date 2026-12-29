//! Identifier uses that a local binding hides, read from the parse tree. A
//! constant read must name the module-level binding, so a parameter, a local
//! declaration at any pattern depth, a function or class declaration, or a
//! catch parameter of the same name in a scope around the use hides it.
//!
//! Two linear passes over the tree. The first records, for every scope, the
//! names declared in it and from which byte each is in force: the whole
//! scope for a parameter, and for JavaScript, whose `let` and `const` hide
//! even earlier uses in their block, and Python, whose assignments make a
//! name local to the whole function; from the end of the declaration in Go,
//! and from the declared name in Java and C#. A Python class body runs in
//! order, so its names are in force from the end of the statement that binds
//! them, and only in the body itself: its methods do not see them. The
//! second pass walks the uses with the stack of the scopes around them that
//! declare anything. Scopes nested deeper than the walk limit are not
//! entered.
use super::*;
use std::collections::{HashMap, HashSet};

// How deep the walks follow nested scopes, as the other scope walks do.
const DEPTH: usize = LIMIT as usize;

// Lookup tables are built while the native tree exists. The single
// consumer takes each result independently, releasing it after its pass.
// An empty collection is a complete negative answer.
pub(crate) struct Projection {
    scope: std::sync::Mutex<Option<Scope>>,
    pub(super) declarations: std::sync::Mutex<Option<(Vec<field_types::Declaration>, bool)>>,
    pub(super) constants: std::sync::Mutex<Option<Vec<std::ops::Range<usize>>>>,
    package: Option<String>,
}

impl std::fmt::Debug for Projection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bindings")
    }
}

pub(super) fn projection(file: &File) -> Option<&Projection> {
    file.facts.as_ref()?.bindings.as_deref()
}

pub(super) fn project(file: &mut File, tree: &Tree) {
    let reader = Reader::of(file);
    let root = unsafe { ts_tree_root_node(tree.0) };
    let fields = field_types::project(file, root);
    let constants = (reader.as_ref().is_some_and(|r| r.shared_tree)
        || (file.language == "PHP" && std::str::from_utf8(&file.content).is_ok()))
    .then(|| field_types::constant_sites(file, root));
    if reader.is_none() && fields.is_none() && constants.is_none() {
        return;
    }
    let scope = reader.map(|r| (r.walk)(root, &file.content));
    let package = (file.language == "Go")
        .then(|| go_local_names::package(file, root))
        .flatten();
    file.facts.get_or_insert_with(Default::default).bindings = Some(Box::new(Projection {
        scope: scope.into(),
        declarations: fields.into(),
        constants: constants.into(),
        package,
    }));
}

// Offset sets are queried only after the walk. Build them in traversal
// order without a hash table per set, then pack small files more tightly.
pub(crate) enum Positions {
    Small(Box<[u16]>),
    Large(Box<[u32]>),
}

impl Positions {
    fn new(mut offsets: Vec<u32>) -> Self {
        offsets.sort_unstable();
        offsets.dedup();
        if offsets.last().is_none_or(|&n| n <= u32::from(u16::MAX)) {
            Self::Small(offsets.into_iter().map(|n| n as u16).collect())
        } else {
            Self::Large(offsets.into_boxed_slice())
        }
    }

    pub(crate) fn contains(&self, at: &usize) -> bool {
        match self {
            Self::Small(v) => u16::try_from(*at).is_ok_and(|n| v.binary_search(&n).is_ok()),
            Self::Large(v) => u32::try_from(*at).is_ok_and(|n| v.binary_search(&n).is_ok()),
        }
    }
}

/// What the scope table reads from one file.
pub(crate) struct Scope {
    /// The uses a local binding hides, as `hidden` returns them.
    pub(crate) hidden: Positions,
    /// The start offsets of identifiers in expression position, the only
    /// places a constant can be read: not an attribute name, a property
    /// key, a label, a type position, a member name after `.`, a call's
    /// name, a named argument or an object initializer's member. None when
    /// the language has no rules here.
    pub(crate) reads: Option<Positions>,
}

/// As `hidden`, with the identifiers in expression position.
pub(crate) fn scope(file: &File, timeout_us: Option<u64>) -> Option<Scope> {
    if let Some(projection) = projection(file) {
        if let Some(scope) = projection
            .scope
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            return Some(scope);
        }
    }
    let Some(reader) = Reader::of(file) else {
        return Some(Scope {
            hidden: Positions::Small(Box::default()),
            reads: None,
        });
    };

    let tree = (reader.parse)(file, timeout_us)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    Some((reader.walk)(root, &file.content))
}

// Select the family once, so each traversal can specialize its node hooks.
struct Reader {
    parse: fn(&File, Option<u64>) -> Option<Tree>,
    walk: fn(Node, &[u8]) -> Scope,
    shared_tree: bool,
}
impl Reader {
    fn new<B: Bindings>() -> Self {
        Self {
            parse: B::parse,
            walk: walk::<B>,
            shared_tree: B::SHARED_TREE,
        }
    }
    fn of(file: &File) -> Option<Self> {
        Some(match file.language.as_str() {
            "JavaScript" | "TypeScript" | "Vue" => Self::new::<javascript::Js>(),
            "Go" => Self::new::<go::Go>(),
            "Java" => Self::new::<jvm::Java>(),
            "C#" => Self::new::<dotnet::CSharp>(),
            "Python" => Self::new::<python::Python>(),
            _ => return None,
        })
    }
}

/// The file's tree as the scope table reads it, for Go, JavaScript,
/// TypeScript, Vue, Java and C#; None for another language or a parse that
/// runs out of `timeout_us`.
pub(super) fn tree(file: &File, timeout_us: Option<u64>) -> Option<Tree> {
    let reader = Reader::of(file).filter(|r| r.shared_tree)?;
    (reader.parse)(file, timeout_us)
}

fn parse(grammar: *const c_void, input: &[u8], timeout_us: Option<u64>) -> Option<Tree> {
    let mut parser = Parser::new(grammar);
    if let Some(micros) = timeout_us {
        // Tree-sitter reads zero as unlimited, even for an expired budget.
        unsafe { ts_parser_set_timeout_micros(parser.0, micros.max(1)) };
    }
    parser.parse(input)
}

trait Bindings {
    const SHARED_TREE: bool = true;
    fn parse(file: &File, timeout_us: Option<u64>) -> Option<Tree>;
    // A function scope (true), a block scope (false), or neither.
    fn scope(ty: &[u8]) -> Option<bool>;
    fn class(_: &[u8]) -> bool {
        false
    }
    fn nonlocal(_: Node) -> bool {
        false
    }
    fn implicit(_: Node, _: &[u8]) -> Option<&'static str> {
        None
    }
    fn outer_iterable(_: Node) -> Option<std::ops::Range<usize>> {
        None
    }
    fn exclude_keys(_: Node, _: Option<Node>, _: &mut HashSet<usize>) {}
    fn anonymous(_: Node, _: Option<Node>) -> bool {
        false
    }
    fn declares_module_names(_: Node) -> bool {
        false
    }
    fn reference(ty: &[u8]) -> bool {
        ty == b"identifier"
    }
    fn expression(_: Node, _: Node, _: Option<Node>) -> bool {
        true
    }
    // Outer names are in force before the node opens its scope. Own
    // names bind inside it, starting at the byte supplied by the reader.
    fn outer(n: Node, parent: Option<Node>, bind: &mut dyn FnMut(Node, Level, usize));
    fn own(n: Node, bind: &mut dyn FnMut(Node, Level, usize));
    fn pattern(n: Node, stack: &mut Vec<Node>, out: &mut Vec<Node>);
}

// Component grammars embed JavaScript functions in a non-JavaScript
// document. Use their original tree, with its exact source positions.
pub(super) fn script_scope(root: Node, src: &[u8]) -> Scope {
    walk::<javascript::Js>(root, src)
}

fn walk<B: Bindings>(root: Node, src: &[u8]) -> Scope {
    let name_of = |n: Node| std::str::from_utf8(n.text(src)).ok();
    // Pass 1: the names each scope declares, and from which byte.
    let mut declared: HashMap<usize, HashMap<&str, usize>> = HashMap::new();
    // The declaring identifiers themselves, which never read anything.
    let mut sites = HashSet::new();
    // Module-level declaring identifiers, which no scope holds: never
    // reads, though no local binding hides them.
    let mut top_sites = HashSet::new();
    // Explicitly nonlocal declarations override assignments in this scope.
    let mut freed: Vec<(usize, &str)> = Vec::new();
    let mut scopes: Vec<Node> = Vec::new();
    let mut functions: Vec<usize> = Vec::new();
    // Each node with its parent, so no lookup walks down from the root.
    let mut stack = vec![(root, false, None::<Node>)];
    while let Some((n, exit, parent)) = stack.pop() {
        if exit {
            if functions.last() == Some(&(scopes.len() - 1)) {
                functions.pop();
            }
            scopes.pop();
            continue;
        }
        let scope = B::scope(n.ty());
        if B::nonlocal(n) {
            if let Some(&i) = functions.last() {
                for c in n.children() {
                    if let Some(name) = name_of(c).filter(|_| c.ty() == b"identifier") {
                        freed.push((scopes[i].id as usize, name));
                    }
                }
            }
        }
        let mut bind =
            |target: Node, level: Level, from: usize, scopes: &[Node], functions: &[usize]| {
                let into = match level {
                    Level::Block => scopes.last(),
                    Level::Function => functions.last().map(|&i| &scopes[i]),
                };
                // A declaring name never reads, at module level too.
                if into.is_none() {
                    let mut found = Vec::new();
                    pattern::<B>(target, &mut found);
                    top_sites.extend(
                        found
                            .into_iter()
                            .filter(|f| name_of(*f).is_some())
                            .map(|f| f.start()),
                    );
                }
                if let Some(s) = into {
                    // A class body binds a name once the statement has run.
                    let from = if B::class(s.ty()) {
                        from.max(n.end())
                    } else {
                        from
                    };
                    let mut found = Vec::new();
                    pattern::<B>(target, &mut found);
                    for (site, name) in found
                        .into_iter()
                        .filter_map(|f| Some((f.start(), name_of(f)?)))
                    {
                        sites.insert(site);
                        let at = declared
                            .entry(s.id as usize)
                            .or_default()
                            .entry(name)
                            .or_insert(from);
                        *at = (*at).min(from);
                    }
                }
            };
        B::outer(n, parent, &mut |t, l, from| {
            bind(t, l, from, &scopes, &functions)
        });
        if n.id != root.id {
            if let Some(function) = scope {
                if scopes.len() >= DEPTH {
                    continue;
                }
                scopes.push(n);
                if function {
                    functions.push(scopes.len() - 1);
                }
                stack.push((n, true, parent));
                B::own(n, &mut |t, l, from| bind(t, l, from, &scopes, &functions));
                if let Some(name) = B::implicit(n, src) {
                    declared.entry(n.id as usize).or_default().insert(name, 0);
                }
            }
        }
        for c in n.children().into_iter().rev() {
            stack.push((c, false, Some(n)));
        }
    }
    for (scope, name) in freed {
        if let Some(d) = declared.get_mut(&scope) {
            d.remove(name);
        }
    }
    // Pass 2: each use against the declaring scopes around it.
    let mut reads = Vec::new();
    let mut out: Vec<_> = sites.iter().map(|&at| at as u32).collect();
    let mut declaring = sites;
    declaring.extend(top_sites);
    // Each declaring scope, the count of function scopes around a use in
    // it, and whether it is a class body, which only its own body sees.
    struct Enclosing<'a> {
        names: &'a HashMap<&'a str, usize>,
        level: usize,
        class: bool,
        outer_iterable: Option<std::ops::Range<usize>>,
    }
    let mut around = Vec::<Enclosing>::new();
    let mut depth = 0usize;
    let mut functions = 0usize;
    // Go composite-literal keys whose literal type does not show them to be
    // values, and the Java anonymous class bodies around a use, where a
    // bare name may be a member the class inherits.
    let mut keys = HashSet::new();
    let mut anonymous = 0usize;
    // Each node with its parent and grandparent, so no lookup walks down
    // from the root.
    let mut stack = vec![(root, 0u8, None::<Node>, None::<Node>)];
    while let Some((n, exit, parent, grand)) = stack.pop() {
        // Bit 1 closes a scope, 2 one that declared something, 4 a
        // function's, 8 leaves an anonymous class body.
        if exit > 0 {
            if exit & 8 != 0 {
                anonymous -= 1;
                continue;
            }
            depth -= 1;
            if exit & 2 != 0 {
                around.pop();
            }
            if exit & 4 != 0 {
                functions -= 1;
            }
            continue;
        }
        let ty = n.ty();
        B::exclude_keys(n, parent, &mut keys);
        if B::anonymous(n, parent) {
            anonymous += 1;
            stack.push((n, 8, parent, grand));
        }
        if B::declares_module_names(n) {
            let mut inner = vec![n];
            while let Some(c) = inner.pop() {
                if B::reference(c.ty()) && name_of(c).is_some() {
                    out.push(c.start() as u32);
                }
                inner.extend(c.children());
            }
            continue;
        }
        if B::reference(ty) {
            if let Some(name) = name_of(n) {
                let at = n.start();
                if !declaring.contains(&at)
                    && anonymous == 0
                    && !keys.contains(&at)
                    && parent.is_none_or(|p| B::expression(n, p, grand))
                {
                    reads.push(at as u32);
                }
                if around.iter().any(|scope| {
                    (!scope.class || scope.level == functions)
                        && !scope
                            .outer_iterable
                            .as_ref()
                            .is_some_and(|r| r.contains(&at))
                        && scope.names.get(name).is_some_and(|&from| from <= at)
                }) {
                    out.push(at as u32);
                }
            }
            continue;
        }
        if let Some(function) = B::scope(ty).filter(|_| n.id != root.id) {
            if depth >= DEPTH {
                continue;
            }
            depth += 1;
            let mut exit = 1;
            if function {
                functions += 1;
                exit |= 4;
            }
            if let Some(d) = declared.get(&(n.id as usize)) {
                let outer_iterable = if function { None } else { B::outer_iterable(n) };
                around.push(Enclosing {
                    names: d,
                    level: functions,
                    class: B::class(ty),
                    outer_iterable,
                });
                exit |= 2;
            }
            stack.push((n, exit, parent, grand));
        }
        for c in n.children().into_iter().rev() {
            stack.push((c, 0, Some(n), parent));
        }
    }
    Scope {
        hidden: Positions::new(out),
        reads: Some(Positions::new(reads)),
    }
}

// Where a loop's body starts, from which its variable is in force.
fn body_start(n: Node) -> usize {
    n.field(b"body").map_or(n.end(), |b| b.start())
}

#[derive(Clone, Copy)]
enum Level {
    // The innermost scope, a block.
    Block,
    // The innermost function scope: a JavaScript `var`, a Python local.
    Function,
}

fn params(n: Node, bind: &mut dyn FnMut(Node, Level, usize)) {
    for key in [&b"parameters"[..], b"parameter"] {
        if let Some(p) = n.field(key) {
            bind(p, Level::Block, 0);
        }
    }
}

// Only the binding side of a pattern declares names. Defaults and type
// annotations can contain reads and are intentionally not visited here.
fn pattern<B: Bindings>(n: Node, out: &mut Vec<Node>) {
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        if n.ty() == b"identifier" {
            out.push(n);
        } else {
            B::pattern(n, &mut stack, out);
        }
    }
}

fn parameter_name(n: Node) -> Option<Node> {
    n.field(b"name").or_else(|| {
        n.children()
            .into_iter()
            .rev()
            .find(|c| c.ty() == b"identifier")
    })
}

#[path = "../lang/dotnet/local_names.rs"]
mod dotnet_local_names;
use self::dotnet_local_names::csharp_declarators;

#[path = "../lang/go/local_names.rs"]
mod go_local_names;
pub(crate) use self::go_local_names::go_package;

#[path = "../lang/dotnet/local_bindings.rs"]
mod dotnet;
#[path = "../lang/go/local_bindings.rs"]
mod go;
#[path = "../lang/javascript/local_bindings.rs"]
mod javascript;
#[path = "../lang/jvm/local_bindings.rs"]
mod jvm;
#[path = "../lang/python/local_bindings.rs"]
mod python;
