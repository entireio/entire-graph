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
    pub(super) declarations: std::sync::Mutex<Option<(field_types::Fields, bool)>>,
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
        parser.micros = micros.max(1);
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
        #[cfg(test)]
        VISITS.with(|v| v.set(v.get() + 1));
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
                #[cfg(test)]
                VISITS.with(|v| v.set(v.get() + 1));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden_in(language: &str, path: &str, src: &str, name: &str) -> Vec<usize> {
        let file = File {
            path: path.into(),
            language: language.into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        };
        let mut out: Vec<_> = hidden(&file, &|n| n == name, None)
            .unwrap()
            .into_iter()
            .collect();
        out.sort();
        out
    }

    // The byte offsets of every whole-word `name` in `src` from line `from`.
    fn uses_on(src: &str, name: &str, lines: &[usize]) -> Vec<usize> {
        let mut out = Vec::new();
        let mut offset = 0;
        for (i, line) in src.split_inclusive('\n').enumerate() {
            if lines.contains(&(i + 1)) {
                for (at, _) in line.match_indices(name) {
                    let b = line.as_bytes();
                    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
                    if (at == 0 || !word(b[at - 1]))
                        && !b.get(at + name.len()).copied().is_some_and(word)
                    {
                        out.push(offset + at);
                    }
                }
            }
            offset += line.len();
        }
        out
    }

    #[test]
    fn javascript_binding_forms_hide_and_controls_stay_free() {
        let src = "const LIMIT = 1;\n\
function p(LIMIT) { return LIMIT; }\n\
function d({ a: { LIMIT } }) { return LIMIT; }\n\
function l() { { let LIMIT = 2; use(LIMIT); } return LIMIT; }\n\
function v() { if (x) { var LIMIT = 2; } return LIMIT; }\n\
function f() { function LIMIT() {} return LIMIT; }\n\
function c() { class LIMIT {} return LIMIT; }\n\
function t() { try { x(); } catch (LIMIT) { return LIMIT; } }\n\
function o(o) { const { a: { LIMIT } } = o; return LIMIT; }\n\
const q = (LIMIT) => LIMIT;\n\
function r() { for (const LIMIT of xs) { use(LIMIT); } return LIMIT; }\n\
const s = (xs) => xs.concat([LIMIT]);\n\
const u = (x) => f([LIMIT], { a: 1 });\n\
function w() { return { LIMIT }; }\n";
        let got = hidden_in("JavaScript", "a.js", src, "LIMIT");
        // Line 4's return, line 11's return and lines 12 to 14 read the constant.
        let mut want = uses_on(src, "LIMIT", &[2, 3, 5, 6, 7, 8, 9, 10]);
        let l4 = uses_on(src, "LIMIT", &[4]);
        want.extend(&l4[..2]);
        let l11 = uses_on(src, "LIMIT", &[11]);
        want.extend(&l11[..2]);
        want.sort();
        assert_eq!(got, want);
    }

    // A `with` alias, an `except` alias and a walrus target bind in their
    // function.
    #[test]
    fn python_with_except_and_walrus_bind_in_their_function() {
        let src = "def tracked(f):\n    return f\n\ndef w(cm):\n    with cm as tracked:\n        @tracked\n        def a():\n            pass\n\ndef e():\n    try:\n        pass\n    except ValueError as tracked:\n        @tracked\n        def b():\n            pass\n\ndef n(x):\n    if (tracked := x):\n        @tracked\n        def c():\n            pass\n\ndef plain():\n    @tracked\n    def d():\n        pass\n";
        let got = hidden_in("Python", "a.py", src, "tracked");
        // Line 25 reads the module function.
        let want = uses_on(src, "tracked", &[5, 6, 13, 14, 19, 20]);
        assert_eq!(got, want);
    }

    // Match captures bind in their function; a dotted value pattern does not.
    #[test]
    fn python_match_captures_bind_in_their_function() {
        let src = "def tracked(f):\n    return f\n\ndef m(x):\n    match x:\n        case {\"d\": tracked}:\n            @tracked\n            def a():\n                pass\n\ndef plain(x):\n    match x:\n        case mod.tracked:\n            pass\n    @tracked\n    def b():\n        pass\n";
        let got = hidden_in("Python", "a.py", src, "tracked");
        // Line 15 reads the module function: line 13 is a value pattern.
        let want = uses_on(src, "tracked", &[6, 7]);
        assert_eq!(got, want);
    }

    // A function-local import binds for the whole function; a module-level
    // one binds nothing here.
    #[test]
    fn python_local_imports_bind_in_their_function() {
        let src = "import os\ndef tracked(f):\n    return f\n\ndef outer():\n    from functools import lru_cache as tracked\n    @tracked\n    def inner():\n        pass\n\ndef plain():\n    @tracked\n    def inner():\n        pass\n";
        let got = hidden_in("Python", "a.py", src, "tracked");
        // Line 6 declares the alias and line 7 reads it; line 12 reads the
        // module function.
        let want = uses_on(src, "tracked", &[6, 7]);
        assert_eq!(got, want);
    }

    // A `var` loop variable binds for the whole function.
    #[test]
    fn javascript_var_loop_variables_bind_for_the_function() {
        let src = "const LIMIT = 1;\nfunction f(xs) { for (var LIMIT of xs) {} return LIMIT; }\nfunction g(xs) { for (let LIMIT of xs) {} return LIMIT; }\n";
        let got = hidden_in("JavaScript", "a.js", src, "LIMIT");
        let mut want = uses_on(src, "LIMIT", &[2]);
        want.push(uses_on(src, "LIMIT", &[3])[0]);
        want.sort();
        assert_eq!(got, want);
    }

    // A name a function declares global or nonlocal stays the outer one,
    // whatever the function later assigns to it.
    #[test]
    fn python_global_and_nonlocal_names_stay_outer() {
        let src = "def tracked(f):\n    return f\n\n\ndef outer():\n    global tracked\n\n    @tracked\n    def inner():\n        pass\n    tracked = inner\n\n\ndef shadow():\n    @tracked\n    def inner():\n        pass\n    tracked = inner\n\n\ndef enclosing():\n    tracked = 1\n\n    def middle():\n        nonlocal tracked\n\n        @tracked\n        def inner():\n            pass\n        tracked = inner\n";
        let got = hidden_in("Python", "a.py", src, "tracked");
        // Line 8 reads the module function; line 15 a local of `shadow`,
        // lines 25 and 27 the local of `enclosing`. Lines 11, 18, 22 and 30
        // assign.
        let want = uses_on(src, "tracked", &[11, 15, 18, 22, 25, 27, 30]);
        assert_eq!(got, want);
    }

    // The package clause is read from the tree, past comments and a
    // byte-order mark.
    #[test]
    fn go_package_comes_from_the_tree() {
        let read = |src: &str| {
            let file = File {
                path: "p.go".into(),
                language: "Go".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            go_package(&file, None).unwrap()
        };
        assert_eq!(
            read("// doc\n/* more */\npackage p_test\n").as_deref(),
            Some("p_test")
        );
        assert_eq!(read("\u{feff}package p\n").as_deref(), Some("p"));
        assert_eq!(read("func f() {}\n"), None);
        // A parse out of time is told apart from a file with no clause.
        let mut big = String::from("package p\n");
        for i in 0..20000 {
            big.push_str(&format!("func f{i}() {{}}\n"));
        }
        let file = File {
            path: "p.go".into(),
            language: "Go".into(),
            content: big.into_bytes(),
            ..Default::default()
        };
        assert_eq!(go_package(&file, Some(1)), None);
    }

    // A select case's receive and a type switch's alias bind in their case.
    #[test]
    fn go_receive_and_type_switch_aliases_hide() {
        let go = "package m\n\nconst Limit = 1\n\nfunc r(ch chan int) int {\n\tselect {\n\tcase Limit := <-ch:\n\t\treturn Limit\n\t}\n\treturn Limit\n}\n\nfunc s(x any) any {\n\tswitch Limit := x.(type) {\n\tcase int:\n\t\treturn Limit\n\t}\n\treturn Limit\n}\n";
        let got = hidden_in("Go", "m.go", go, "Limit");
        // Lines 10 and 18 read the constant after each statement.
        let want = uses_on(go, "Limit", &[7, 8, 14, 16]);
        assert_eq!(got, want);
    }

    // A setter's implicit `value` hides a constant of that name; a getter
    // has none.
    #[test]
    fn csharp_setters_bind_their_implicit_value() {
        let cs = "class C {\n  const int value = 1;\n  int P {\n    get { return value; }\n    set { Use(value); }\n  }\n  event System.Action E { add { Use(value); } remove { Use(value); } }\n}\n";
        let got = hidden_in("C#", "C.cs", cs, "value");
        let want = uses_on(cs, "value", &[5, 7]);
        assert_eq!(got, want);
    }

    // A loop variable is not in force in the iterable it ranges over, nor a
    // resource in the resources before it.
    #[test]
    fn java_and_csharp_loop_variables_start_at_the_body() {
        let java = "class Box {\n  static final int LIMIT = 3;\n  void e() {\n    for (int LIMIT : new int[]{LIMIT}) {\n      use(LIMIT);\n    }\n  }\n  void t() throws Exception {\n    try (Res a = open(LIMIT); Res LIMIT = open(2)) {\n      use(LIMIT);\n    }\n  }\n}\n";
        let got = hidden_in("Java", "Box.java", java, "LIMIT");
        let l4 = uses_on(java, "LIMIT", &[4]);
        let l9 = uses_on(java, "LIMIT", &[9]);
        let mut want = vec![l4[0], l9[1]];
        want.extend(uses_on(java, "LIMIT", &[5, 10]));
        want.sort();
        assert_eq!(got, want);

        let cs = "class Box {\n  const int LIMIT = 3;\n  void e() {\n    foreach (var LIMIT in new[] { LIMIT }) {\n      Use(LIMIT);\n    }\n  }\n  void f() {\n    for (int LIMIT = 0; LIMIT < 3; LIMIT++) {}\n    using (var LIMIT = Open()) { Use(LIMIT); }\n    Use(LIMIT);\n  }\n}\n";
        let got = hidden_in("C#", "Box.cs", cs, "LIMIT");
        // Line 11 reads the constant after the loop and the using.
        let l4 = uses_on(cs, "LIMIT", &[4]);
        let mut want = vec![l4[0]];
        want.extend(uses_on(cs, "LIMIT", &[5, 9, 10]));
        assert_eq!(got, want);
    }

    // A class body binds in order and only for itself; a function's locals
    // reach its nested functions.
    #[test]
    fn python_class_bodies_bind_in_order_and_only_for_themselves() {
        let src = "def log(f):\n    return f\n\n\nclass C:\n    @log\n    def log(self):\n        pass\n\n    def m(self):\n        @log\n        def inner():\n            pass\n\n    @log\n    def n(self):\n        pass\n\n\ndef outer(log):\n    def nested():\n        return log\n";
        let got = hidden_in("Python", "a.py", src, "log");
        // Line 7 and line 20 declare; line 15 runs after the method `log`;
        // line 22 reads `outer`'s parameter. Lines 6 and 11 read the module
        // function.
        let want = uses_on(src, "log", &[7, 15, 20, 22]);
        assert_eq!(got, want);
    }

    #[test]
    fn go_java_and_csharp_binding_forms_hide() {
        let go = "package m\n\nconst LIMIT = 1\n\nfunc p(LIMIT int) int { return LIMIT }\nfunc s() int { LIMIT := 2; return LIMIT }\nfunc g() int {\n\tvar (\n\t\tLIMIT int\n\t)\n\treturn LIMIT\n}\nfunc r(xs []int) { for _, LIMIT := range xs { use(LIMIT) } }\nfunc free() int { return LIMIT }\n";
        let got = hidden_in("Go", "m.go", go, "LIMIT");
        let want = uses_on(go, "LIMIT", &[5, 6, 9, 11, 13]);
        assert_eq!(got, want);

        let java = "class Box {\n  static final int LIMIT = 3;\n  int p(int LIMIT) { return LIMIT; }\n  int l() { int LIMIT = 2; return LIMIT; }\n  int e(int[] xs) { for (int LIMIT : xs) { return LIMIT; } return 0; }\n  int c() { try { x(); } catch (Exception LIMIT) { return 1; } return LIMIT; }\n  int read() { return LIMIT; }\n}\n";
        let got = hidden_in("Java", "Box.java", java, "LIMIT");
        let mut want = uses_on(java, "LIMIT", &[3, 4, 5]);
        want.push(uses_on(java, "LIMIT", &[6])[0]);
        want.sort();
        assert_eq!(got, want);

        let cs = "class Box {\n  const int Limit = 3;\n  int P(int Limit) { return Limit; }\n  int L() { var Limit = 2; return Limit; }\n  int F(int[] xs) { foreach (var Limit in xs) { return Limit; } return 0; }\n  int Read() { return Limit; }\n}\n";
        let got = hidden_in("C#", "Box.cs", cs, "Limit");
        let want = uses_on(cs, "Limit", &[3, 4, 5]);
        assert_eq!(got, want);
    }

    // Deciding expression positions reads each node's parent from the walk
    // itself: no lookup walks down from the root, however deep the source.
    #[test]
    fn expression_positions_need_no_parent_lookups() {
        let depth = 2000;
        let cases = [
            (
                "JavaScript",
                "a.js",
                format!(
                    "const Y = 1;\nconst x = {}Y{};\n",
                    "[".repeat(depth),
                    ", Y]".repeat(depth)
                ),
            ),
            (
                "Go",
                "m.go",
                format!(
                    "package m\n\nconst Y = 1\n\nvar x = {}Y{}\n",
                    "f(".repeat(depth),
                    ", Y)".repeat(depth)
                ),
            ),
            (
                "Java",
                "A.java",
                format!(
                    "class A {{ static final int Y = 1; int x = {}Y{}; }}\n",
                    "f(".repeat(depth),
                    ", Y)".repeat(depth)
                ),
            ),
            (
                "C#",
                "A.cs",
                format!(
                    "class A {{ const int Y = 1; int x = {}Y{}; }}\n",
                    "F(".repeat(depth),
                    ", Y)".repeat(depth)
                ),
            ),
        ];
        for (language, path, src) in cases {
            let file = File {
                path: path.into(),
                language: language.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            super::super::extra::PARENT_CALLS.with(|c| c.set(0));
            VISITS.with(|v| v.set(0));
            let scope = scope(&file, None).unwrap();
            assert!(
                scope.reads.is_some_and(|r| match r {
                    Positions::Small(v) => v.len(),
                    Positions::Large(v) => v.len(),
                } > depth),
                "{language}"
            );
            assert_eq!(
                super::super::extra::PARENT_CALLS.with(|c| c.get()),
                0,
                "{language}"
            );
            // Two passes, each visiting a node and closing its scopes.
            let visits = VISITS.with(|v| v.get());
            assert!(visits < 2 * 8 * (depth + 16) * 2, "{language}: {visits}");
        }
    }

    // The walk inside a module statement and the scan of a literal's keys
    // count as visits, and stay one per node.
    #[test]
    fn module_statements_and_literal_keys_cost_one_visit_per_node() {
        let n = 20000;
        let names: Vec<String> = (0..n).map(|i| format!("X{i}")).collect();
        let js = format!("export {{ {} }};\n", names.join(", "));
        let keys: Vec<String> = (0..n).map(|i| format!("K{i}: 1")).collect();
        let go = format!("package m\n\nvar s = S{{{}}}\n", keys.join(", "));
        for (language, path, src) in [("JavaScript", "a.js", js), ("Go", "m.go", go)] {
            let file = File {
                path: path.into(),
                language: language.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            VISITS.with(|v| v.set(0));
            let _ = scope(&file, None).unwrap();
            let visits = VISITS.with(|v| v.get());
            assert!(visits <= 2 * 6 * n + 64, "{language}: {visits}");
        }
    }

    // Nested arrays open no scope: the walk visits each node a fixed number
    // of times, however deep or long the literal is.
    #[test]
    fn nested_array_literals_cost_one_visit_per_node() {
        let mut src = String::from("const X = 1;\nexport const T = [");
        for _ in 0..20000 {
            src.push_str("[X],");
        }
        src.push_str("];\n");
        let file = File {
            path: "t.ts".into(),
            language: "TypeScript".into(),
            content: src.into_bytes(),
            ..Default::default()
        };
        VISITS.with(|v| v.set(0));
        assert!(hidden(&file, &|n| n == "X", None).unwrap().is_empty());
        let nodes = VISITS.with(|v| v.get());
        // Two passes, each visiting every node once.
        assert!(nodes <= 2 * 4 * 20000 + 64, "{nodes} visits");
    }
}

#[cfg(test)]
pub(crate) fn hidden(
    file: &File,
    wanted: &dyn Fn(&str) -> bool,
    timeout_us: Option<u64>,
) -> Option<HashSet<usize>> {
    scope(file, timeout_us).map(|s| {
        let offsets: Vec<usize> = match s.hidden {
            Positions::Small(v) => v.iter().map(|n| *n as usize).collect(),
            Positions::Large(v) => v.iter().map(|n| *n as usize).collect(),
        };
        offsets
            .into_iter()
            .filter(|&at| {
                let text = std::str::from_utf8(&file.content[at..]).unwrap();
                wanted(
                    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '$'))
                        .next()
                        .unwrap(),
                )
            })
            .collect()
    })
}

#[cfg(test)]
thread_local! {
    pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
