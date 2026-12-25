//! Cross-file references for Clojure, F#, Haskell, R and Protocol Buffers,
//! read from each file's syntax tree: the module a file declares, its
//! imports, and the names its code constructs, calls, extends or uses as a
//! type. Resolution against declarations happens in `edges::references`.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// The Clojure namespace, Haskell module or Protocol Buffers package.
    pub module: Option<String>,
    /// F# namespaces and modules, by full name, with their byte range.
    pub scopes: Vec<Scope>,
    pub imports: Vec<Import>,
    pub refs: Vec<Ref>,
    /// A Haskell module's explicit export list (without `module X`
    /// entries). `None` exports everything the module declares.
    pub exports: Option<Vec<String>>,
    /// Clojure vars a file declares private (`defn-`, `^:private`).
    pub private: Vec<String>,
    /// F# and Haskell names in type positions (annotations, signatures,
    /// base types), as references with no relation of their own.
    pub types: Vec<Ref>,
    /// A Haskell export list re-exports a module (`module X`).
    pub reexports: bool,
}

#[derive(Debug)]
pub(crate) struct Scope {
    pub name: String,
    pub span: std::ops::Range<usize>,
    /// A `namespace` declaration rather than a module.
    pub namespace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportKind {
    /// A module or namespace declared in source.
    Module,
    /// An installed package, never a workspace file.
    Package,
    /// A file named by its path.
    Path,
}

#[derive(Debug)]
pub(crate) struct Import {
    pub kind: ImportKind,
    pub spec: String,
    pub alias: Option<String>,
    /// Names the import brings into unqualified scope. `None` brings all.
    pub names: Option<Vec<String>>,
    /// Haskell `hiding`: `names` are excluded rather than included.
    pub hiding: bool,
    /// Haskell `qualified` and a Clojure require without `:refer`.
    pub qualified: bool,
    /// Protocol Buffers `import public`.
    pub public: bool,
    pub line: usize,
    /// Where the import applies (F# opens are scoped to their parent).
    pub scope: std::ops::Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefKind {
    Call,
    Construct,
    Extends,
    Implements,
    Field,
    Param,
    Return,
}

#[derive(Debug)]
pub(crate) struct Ref {
    pub kind: RefKind,
    /// The module, alias or type that qualifies `name`, or empty.
    pub qualifier: String,
    pub name: String,
    pub offset: usize,
    pub line: usize,
    /// The top-level declaration that owns the reference, when the
    /// symbol's span cannot (later Haskell clauses).
    pub owner: Option<std::sync::Arc<str>>,
}

fn line(n: Node) -> usize {
    unsafe { ts_node_start_point(n).row as usize + 1 }
}

fn text(n: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(n.text(src)).into_owned()
}

/// The file's references, parsed once and shared by every resolver.
pub(crate) fn of(f: &File) -> Option<&Facts> {
    f.references
        .get_or_init(|| facts(&f.language, &f.content).map(Box::new))
        .as_deref()
}

/// The namespaces and modules enclosing `offset`, outermost first, with the
/// dotted prefixes they also enclose (`module A.B` encloses `A`), innermost
/// first.
pub(crate) fn enclosing(facts: &Facts, offset: usize) -> Vec<String> {
    let mut scopes: Vec<_> = facts
        .scopes
        .iter()
        .filter(|s| s.span.contains(&offset))
        .map(|s| s.name.as_str())
        .collect();
    scopes.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out: Vec<String> = Vec::new();
    for scope in scopes {
        let mut name = scope;
        loop {
            if !out.iter().any(|o| o == name) {
                out.push(name.to_owned());
            }
            match name.rsplit_once('.') {
                Some((parent, _)) => name = parent,
                None => break,
            }
        }
    }
    out
}

/// Parses a supported file and reads its references. `None` when the
/// language is not covered or the parse fails; the declaration pass reports
/// parse failures.
pub(crate) fn facts(language: &str, src: &[u8]) -> Option<Facts> {
    let mut injected = 0;
    let (grammar, text): (_, std::borrow::Cow<[u8]>) = match language {
        "Protocol Buffers" => {
            let (masked, prefix) = proto::masked(src);
            injected = prefix;
            (unsafe { tree_sitter_proto() }, masked.into())
        }
        "F#" => (
            grammar_for(language, "", false, false)?.1,
            mask::fsharp(src).into(),
        ),
        "Clojure" | "ClojureScript" | "Haskell" | "R" => {
            (grammar_for(language, "", false, false)?.1, src.into())
        }
        _ => return None,
    };
    let mut parser = Parser::new(grammar);
    let tree = parser.parse(&text)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    match language {
        "Protocol Buffers" => protobuf(root, &text, &mut facts),
        "F#" => fsharp(root, &text, &mut facts),
        "Haskell" => haskell(root, &text, &mut facts),
        "R" => r(root, &text, &mut facts),
        _ => clojure(root, &text, &mut facts),
    }
    if injected > 0 {
        // Report positions in the authored source, after the synthetic line.
        for r in &mut facts.refs {
            r.offset = r.offset.saturating_sub(injected);
            r.line = r.line.saturating_sub(1);
        }
        for i in &mut facts.imports {
            i.line = i.line.saturating_sub(1);
        }
    }
    Some(facts)
}

/// Every node under `root` in source order, at most `LIMIT` deep.
fn preorder(root: Node, mut visit: impl FnMut(Node) -> bool) {
    let mut stack = vec![(root, 0)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT || !visit(n) {
            continue;
        }
        stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1)));
    }
}

// Clojure

fn clj_values(n: Node) -> Vec<Node> {
    n.children()
        .into_iter()
        .filter(|c| {
            !matches!(
                c.ty(),
                b"comment" | b"dis_expr" | b"meta_lit" | b"old_meta_lit"
            )
        })
        .collect()
}

/// A symbol as its namespace and name.
fn clj_sym(n: Node, src: &[u8]) -> Option<(String, String)> {
    if n.ty() != b"sym_lit" {
        return None;
    }
    let name = text(n.field(b"name")?, src);
    let ns = n
        .field(b"namespace")
        .map(|ns| text(ns, src))
        .unwrap_or_default();
    Some((ns, name))
}

fn clj_head(n: Node, src: &[u8]) -> Option<String> {
    if n.ty() != b"list_lit" {
        return None;
    }
    let (ns, name) = clj_sym(*clj_values(n).first()?, src)?;
    ns.is_empty().then_some(name)
}

fn clj_keyword(n: Node, src: &[u8]) -> Option<String> {
    if n.ty() != b"kwd_lit" {
        return None;
    }
    Some(text(n.field(b"name")?, src))
}

/// Forms whose list children define methods rather than call them.
const CLJ_DEFINERS: &[&str] = &[
    "defprotocol",
    "definterface",
    "defrecord",
    "deftype",
    "extend-type",
    "extend-protocol",
    "reify",
    "proxy",
];

fn clojure(root: Node, src: &[u8], facts: &mut Facts) {
    for form in clj_values(root) {
        if let Some(head @ ("defn" | "defn-" | "def" | "defonce" | "defmacro")) =
            clj_head(form, src).as_deref()
        {
            let name = clj_values(form).get(1).copied();
            let marked = name.is_some_and(|n| {
                n.children().into_iter().any(|m| {
                    matches!(m.ty(), b"meta_lit" | b"old_meta_lit")
                        && m.children()
                            .into_iter()
                            .any(|k| clj_keyword(k, src).as_deref() == Some("private"))
                })
            });
            if head == "defn-" || marked {
                if let Some((_, name)) = name.and_then(|n| clj_sym(n, src)) {
                    facts.private.push(name);
                }
            }
        }
        match clj_head(form, src).as_deref() {
            Some("ns") => {
                let values = clj_values(form);
                if facts.module.is_none() {
                    facts.module = values.get(1).and_then(|n| clj_sym(*n, src)).map(|s| s.1);
                }
                for clause in values.iter().skip(2) {
                    let Some(first) = clj_values(*clause).first().copied() else {
                        continue;
                    };
                    let Some(keyword) = clj_keyword(first, src) else {
                        continue;
                    };
                    if matches!(keyword.as_str(), "require" | "use") {
                        for spec in clj_values(*clause).into_iter().skip(1) {
                            clj_libspec(spec, keyword == "use", src, facts);
                        }
                    }
                }
            }
            Some(head @ ("require" | "use")) => {
                for arg in clj_values(form).into_iter().skip(1) {
                    if arg.ty() == b"quoting_lit" {
                        if let Some(spec) = arg.field(b"value") {
                            clj_libspec(spec, head == "use", src, facts);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // Quoted, commented and discarded forms do not run, unquotes inside a
    // syntax quote do, and a local binding shadows a var: the exclusions
    // the ordinary call scan also uses (`clj_local_heads`).
    let excluded = call_sites::collect(root, src, Language::Clojure);
    preorder(root, |n| {
        if n.ty() != b"list_lit" {
            return true;
        }
        let values = clj_values(n);
        let Some(&head) = values.first() else {
            return true;
        };
        if excluded.iter().any(|r| r.contains(&head.start())) {
            return true;
        }
        // A record or type names the protocols and interfaces it implements
        // between its field vector and its methods.
        if matches!(clj_head(n, src).as_deref(), Some("defrecord" | "deftype")) {
            for protocol in values.iter().skip(3) {
                if let Some((qualifier, name)) = clj_sym(*protocol, src) {
                    facts.refs.push(Ref {
                        kind: RefKind::Implements,
                        qualifier,
                        name,
                        offset: n.start(),
                        line: line(*protocol),
                        owner: None,
                    });
                }
            }
        }
        // A method definition inside a protocol, record or type is not a call.
        let defined = n
            .parent()
            .and_then(|p| clj_head(p, src))
            .is_some_and(|h| CLJ_DEFINERS.contains(&h.as_str()));
        if defined {
            return true;
        }
        let Some((ns, name)) = clj_sym(head, src) else {
            return true;
        };
        let (kind, ns, name) = if ns.is_empty() && name == "new" {
            let Some((ns, class)) = values.get(1).and_then(|c| clj_sym(*c, src)) else {
                return true;
            };
            (RefKind::Construct, ns, class)
        } else if let Some(record) = name
            .strip_prefix("map->")
            .or_else(|| name.strip_prefix("->"))
        {
            (RefKind::Construct, ns, record.to_owned())
        } else if let Some(class) = name.strip_suffix('.').filter(|c| !c.ends_with('.')) {
            (RefKind::Construct, ns, class.to_owned())
        } else {
            (RefKind::Call, ns, name)
        };
        if name.is_empty() {
            return true;
        }
        facts.refs.push(Ref {
            kind,
            qualifier: ns,
            name,
            offset: head.start(),
            line: line(head),
            owner: None,
        });
        true
    });
}

/// One libspec: `a.b`, `[a.b :as x :refer [f]]`, or a prefix list
/// `[a b [c :as d]]` naming `a.b` and `a.c`. Nested prefix lists are walked
/// with an explicit stack, at most `LIMIT` deep.
fn clj_libspec(spec: Node, all: bool, src: &[u8], facts: &mut Facts) {
    // Siblings share their prefix list's prefix; a spec longer than any
    // namespace name, or imports past the cap, are not read. The work stays
    // linear in the source however wide or long a prefix list is.
    let mut stack: Vec<(Node, std::rc::Rc<str>, u32)> = vec![(spec, "".into(), 0)];
    while let Some((spec, prefix, depth)) = stack.pop() {
        if depth >= LIMIT || facts.imports.len() >= CLJ_IMPORT_LIMIT {
            continue;
        }
        let full = |name: &str| -> Option<String> {
            if prefix.len() + 1 + name.len() > CLJ_SPEC_LIMIT {
                None
            } else if prefix.is_empty() {
                Some(name.to_owned())
            } else {
                Some(format!("{prefix}.{name}"))
            }
        };
        match spec.ty() {
            b"sym_lit" => {
                let named = clj_sym(spec, src).filter(|s| s.0.is_empty());
                if let Some(spec_name) = named.and_then(|(_, name)| full(&name)) {
                    facts.imports.push(Import {
                        kind: ImportKind::Module,
                        spec: spec_name,
                        alias: None,
                        names: None,
                        hiding: false,
                        qualified: !all,
                        public: false,
                        line: line(spec),
                        scope: 0..usize::MAX,
                    });
                }
            }
            b"vec_lit" | b"list_lit" => {
                let values = clj_values(spec);
                let Some((_, name)) = values.first().and_then(|n| clj_sym(*n, src)) else {
                    continue;
                };
                let prefix_list = values
                    .get(1)
                    .is_some_and(|n| matches!(n.ty(), b"sym_lit" | b"vec_lit" | b"list_lit"));
                if prefix_list {
                    let Some(nested) = full(&name) else {
                        continue;
                    };
                    let nested: std::rc::Rc<str> = nested.into();
                    for value in values.into_iter().skip(1).rev() {
                        stack.push((value, nested.clone(), depth + 1));
                    }
                    continue;
                }
                let Some(spec_name) = full(&name) else {
                    continue;
                };
                // `:refer [f]` and `:only [f]` name what comes into scope,
                // `:refer :all` and a bare `:use` bring every public var, and
                // `:exclude [f]` brings all but those.
                let symbols = |v: Node| -> Vec<String> {
                    clj_values(v)
                        .into_iter()
                        .filter_map(|n| clj_sym(n, src).map(|s| s.1))
                        .collect()
                };
                let (mut alias, mut names, mut hiding, mut refer_all) = (None, None, false, all);
                let mut i = 1;
                while i + 1 < values.len() {
                    let value = values[i + 1];
                    match clj_keyword(values[i], src).as_deref() {
                        Some("as") => alias = clj_sym(value, src).map(|s| s.1),
                        Some("refer" | "only") if value.ty() == b"vec_lit" => {
                            names = Some(symbols(value));
                            refer_all = false;
                        }
                        Some("refer") if clj_keyword(value, src).as_deref() == Some("all") => {
                            refer_all = true;
                        }
                        Some("exclude") if value.ty() == b"vec_lit" => {
                            names = Some(symbols(value));
                            hiding = true;
                        }
                        _ => {}
                    }
                    i += 2;
                }
                facts.imports.push(Import {
                    kind: ImportKind::Module,
                    spec: spec_name,
                    alias,
                    names: if refer_all && !hiding {
                        None
                    } else {
                        names.clone()
                    },
                    hiding,
                    qualified: !refer_all && names.is_none(),
                    public: false,
                    line: line(spec),
                    scope: 0..usize::MAX,
                });
            }
            _ => {}
        }
    }
}

/// Scopes deeper than this are not tracked: every name in them is read as
/// possibly local, so no call there resolves to a var.
const CLJ_SCOPE_DEPTH: usize = 256;

struct CljScope {
    names: Vec<String>,
    parent: Option<std::rc::Rc<CljScope>>,
    depth: usize,
}

/// A scope inside `parent`. The chain stops growing at `CLJ_SCOPE_DEPTH`:
/// past it every name reads as local, so the chain, and the recursion that
/// frees it, stay bounded however long a binding vector or deep a nesting.
fn clj_push(
    parent: Option<std::rc::Rc<CljScope>>,
    names: Vec<String>,
) -> Option<std::rc::Rc<CljScope>> {
    let depth = parent.as_ref().map_or(0, |s| s.depth + 1);
    if depth > CLJ_SCOPE_DEPTH {
        return parent;
    }
    Some(std::rc::Rc::new(CljScope {
        names,
        parent,
        depth,
    }))
}

fn clj_in_scope(mut scope: Option<&CljScope>, name: &str) -> bool {
    while let Some(s) = scope {
        if s.depth >= CLJ_SCOPE_DEPTH || s.names.iter().any(|n| n == name) {
            return true;
        }
        scope = s.parent.as_deref();
    }
    false
}

/// The symbols a binding pattern binds, read by position: a symbol; the
/// elements of a vector (`[a & more :as all]`); and in a map, the names
/// under `:keys`, `:strs` and `:syms`, the `:as` name, and the binding
/// forms in key position (`{a :a}`). Lookup keys and `:or` defaults are
/// expressions and bind nothing.
fn clj_pattern(p: Node, src: &[u8], out: &mut Vec<String>) {
    let mut stack = vec![(p, 0u32)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        match n.ty() {
            b"sym_lit" => {
                if let Some((ns, name)) = clj_sym(n, src) {
                    if ns.is_empty() && name != "&" {
                        out.push(name);
                    }
                }
            }
            b"vec_lit" => {
                let values = clj_values(n);
                let mut i = 0;
                while i < values.len() {
                    if clj_keyword(values[i], src).as_deref() == Some("as") {
                        if let Some(name) = values.get(i + 1) {
                            stack.push((*name, depth + 1));
                        }
                        i += 2;
                        continue;
                    }
                    stack.push((values[i], depth + 1));
                    i += 1;
                }
            }
            b"map_lit" => {
                let values = clj_values(n);
                for pair in values.chunks(2) {
                    let [key, value] = pair else {
                        continue;
                    };
                    match clj_keyword(*key, src) {
                        Some(k) if k == "as" => stack.push((*value, depth + 1)),
                        // `:keys [a b]`, also namespaced as `:ns/keys`.
                        Some(k) if matches!(k.as_str(), "keys" | "strs" | "syms") => {
                            for name in clj_values(*value) {
                                if let Some((_, local)) = clj_sym(name, src) {
                                    out.push(local);
                                } else if let Some(local) = clj_keyword(name, src) {
                                    out.push(local);
                                }
                            }
                        }
                        Some(_) => {}
                        // `{a :a}` and nested `{[x y] :point}` bind the key.
                        None => stack.push((*key, depth + 1)),
                    }
                }
            }
            _ => {}
        }
    }
}

/// The longest Clojure namespace name read from a libspec.
pub(crate) const CLJ_SPEC_LIMIT: usize = 1024;
/// The most Clojure libspecs read from one file.
pub(crate) const CLJ_IMPORT_LIMIT: usize = 4096;

const CLJ_FUNCTIONS: &[&str] = &["defn", "defn-", "fn", "defmacro", "defmethod"];
const CLJ_LETS: &[&str] = &[
    "let",
    "loop",
    "binding",
    "for",
    "doseq",
    "when-let",
    "if-let",
    "when-some",
    "if-some",
    "with-open",
    "dotimes",
    "when-first",
];

/// The heads of Clojure call forms that name a local rather than a var, as
/// byte ranges: names bound by an enclosing parameter list, `let`-style
/// binding vector, `letfn` or record field vector, and the definition heads
/// of `letfn` functions. A form whose binding vector this walk does not
/// know (an unfamiliar macro) binds every symbol in it, so a shadowed call
/// is withheld rather than resolved to the outer var. One walk, in scope
/// order from the syntax tree.
pub(super) fn clj_local_heads(root: Node, src: &[u8]) -> Vec<std::ops::Range<usize>> {
    use std::rc::Rc;
    let mut out = Vec::new();
    let mut stack: Vec<(Node, Option<Rc<CljScope>>, u32, bool)> = vec![(root, None, 0, false)];
    while let Some((n, scope, depth, defines)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let mut names = Vec::new();
        let mut definitions = Vec::new();
        // A binding vector walked pair by pair, each part with its own scope.
        let mut sequential: Vec<(Node, Option<Rc<CljScope>>)> = Vec::new();
        let mut skip = None;
        let mut body = None;
        let mut otherwise = None;
        if n.ty() == b"list_lit" {
            let values = clj_values(n);
            let head = values
                .first()
                .and_then(|h| clj_sym(*h, src).map(|s| (*h, s)));
            if let Some((h, (ns, name))) = &head {
                if defines || ns.is_empty() && clj_in_scope(scope.as_deref(), name) {
                    out.push(h.start()..h.end());
                }
            }
            let head_name = head
                .as_ref()
                .filter(|(_, (ns, _))| ns.is_empty())
                .map(|(_, s)| s.1.as_str());
            let parent_head = n.parent().and_then(|p| clj_head(p, src));
            // One arity of a multi-arity function, or a letfn definition.
            if values.first().is_some_and(|v| v.ty() == b"vec_lit")
                && parent_head
                    .as_deref()
                    .is_some_and(|h| CLJ_FUNCTIONS.contains(&h))
            {
                clj_pattern(values[0], src, &mut names);
            }
            if defines {
                if let Some(params) = values.iter().skip(1).find(|v| v.ty() == b"vec_lit") {
                    clj_pattern(*params, src, &mut names);
                }
            }
            match head_name {
                Some(h) if CLJ_FUNCTIONS.contains(&h) => {
                    // `(fn name [x] ...)` binds its own name.
                    if h == "fn" {
                        if let Some((ns, own)) = values.get(1).and_then(|v| clj_sym(*v, src)) {
                            if ns.is_empty() {
                                names.push(own);
                            }
                        }
                    }
                    if let Some(params) = values.iter().skip(1).find(|v| v.ty() == b"vec_lit") {
                        clj_pattern(*params, src, &mut names);
                    }
                }
                Some(h) if CLJ_LETS.contains(&h) => {
                    if let Some(bindings) = values.get(1).filter(|v| v.ty() == b"vec_lit") {
                        // Each binding is in scope after its initializer:
                        // `(let [f (f)] ...)` calls the outer `f`.
                        let pairs = clj_values(*bindings);
                        let mut earlier = scope.clone();
                        for pair in pairs.chunks(2) {
                            if let Some(init) = pair.get(1) {
                                sequential.push((*init, earlier.clone()));
                            }
                            let mut bound = Vec::new();
                            clj_pattern(pair[0], src, &mut bound);
                            sequential.push((pair[0], earlier.clone()));
                            if !bound.is_empty() {
                                earlier = clj_push(earlier, bound);
                            }
                        }
                        // The body sees every binding, through the same chain,
                        // except the else branch of `if-let` and `if-some`.
                        body = Some(earlier);
                        skip = Some(bindings.id);
                        if matches!(h, "if-let" | "if-some") {
                            otherwise = values.get(3).map(|v| v.id);
                        }
                    }
                }
                Some("letfn") => {
                    if let Some(bindings) = values.get(1).filter(|v| v.ty() == b"vec_lit") {
                        for f in clj_values(*bindings) {
                            if let Some((_, own)) =
                                clj_values(f).first().and_then(|v| clj_sym(*v, src))
                            {
                                names.push(own);
                                definitions.push(f.id);
                            }
                        }
                    }
                }
                Some("ns" | "quote" | "comment") => {}
                Some(_) => {
                    // A vector after the head may bind, as in a macro or a
                    // record's fields; read its symbols as bound.
                    for v in values.iter().skip(1).filter(|v| v.ty() == b"vec_lit") {
                        clj_pattern(*v, src, &mut names);
                    }
                }
                None => {}
            }
        }
        let outer = scope.clone();
        let inner = if let Some(body) = body {
            body
        } else if names.is_empty() {
            scope
        } else {
            clj_push(scope, names)
        };
        for child in n.children().into_iter().rev() {
            if Some(child.id) == skip {
                for (part, part_scope) in sequential.drain(..).rev() {
                    stack.push((part, part_scope, depth + 2, false));
                }
                continue;
            }
            let defines = definitions.contains(&child.id);
            let child_scope = if Some(child.id) == otherwise {
                outer.clone()
            } else {
                inner.clone()
            };
            stack.push((child, child_scope, depth + 1, defines));
        }
    }
    out
}

// F#

fn fs_long(n: Node, src: &[u8]) -> String {
    n.children()
        .into_iter()
        .filter(|c| c.ty() == b"identifier")
        .map(|c| text(c, src))
        .collect::<Vec<_>>()
        .join(".")
}

fn fsharp(root: Node, src: &[u8], facts: &mut Facts) {
    // Type names in annotations, base types and signatures.
    preorder(root, |n| {
        if n.ty() == b"simple_type" {
            if let Some(ty) = n.child(b"long_identifier") {
                let full = fs_long(ty, src);
                let name = full.rsplit('.').next().unwrap_or(&full).to_owned();
                facts.types.push(Ref {
                    kind: RefKind::Field,
                    qualifier: String::new(),
                    name,
                    offset: n.start(),
                    line: line(n),
                    owner: None,
                });
            }
        }
        true
    });
    // Namespaces and modules nest; record each with its full name.
    let mut stack = vec![(root, String::new(), 0)];
    while let Some((n, path, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let join = |name: String| {
            if path.is_empty() {
                name
            } else {
                format!("{path}.{name}")
            }
        };
        let mut inner = path.clone();
        match n.ty() {
            b"namespace" | b"named_module" => {
                if let Some(name) = n.field(b"name") {
                    let name = fs_long(name, src);
                    let name = name.strip_prefix("global.").unwrap_or(&name).to_owned();
                    if name != "global" {
                        inner = join(name);
                        facts.scopes.push(Scope {
                            name: inner.clone(),
                            span: n.start()..n.end(),
                            namespace: n.ty() == b"namespace",
                        });
                    }
                }
            }
            b"module_defn" => {
                if let Some(name) = n.child(b"identifier") {
                    inner = join(text(name, src));
                    facts.scopes.push(Scope {
                        name: inner.clone(),
                        span: n.start()..n.end(),
                        namespace: false,
                    });
                }
            }
            b"import_decl" => {
                if let Some(name) = n.child(b"long_identifier") {
                    let parent = n.parent().unwrap_or(root);
                    facts.imports.push(Import {
                        kind: ImportKind::Module,
                        spec: fs_long(name, src),
                        alias: None,
                        names: None,
                        hiding: false,
                        qualified: false,
                        public: false,
                        line: line(n),
                        scope: n.start()..parent.end(),
                    });
                }
            }
            b"class_inherits_decl" | b"interface_implementation" => {
                let kind = if n.ty() == b"class_inherits_decl" {
                    RefKind::Extends
                } else {
                    RefKind::Implements
                };
                let ty = n
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"simple_type")
                    .and_then(|t| t.child(b"long_identifier"));
                if let Some(ty) = ty {
                    let full = fs_long(ty, src);
                    let (qualifier, name) = full.rsplit_once('.').unwrap_or(("", &full));
                    facts.refs.push(Ref {
                        kind,
                        qualifier: qualifier.to_owned(),
                        name: name.to_owned(),
                        offset: n.start(),
                        line: line(n),
                        owner: None,
                    });
                }
            }
            b"long_identifier_or_op" => {
                let full = n
                    .child(b"long_identifier")
                    .map(|l| fs_long(l, src))
                    .or_else(|| n.child(b"identifier").map(|i| text(i, src)))
                    .unwrap_or_default();
                let (qualifier, name) = full.rsplit_once('.').unwrap_or(("", &full));
                if name.starts_with(|c: char| c.is_ascii_uppercase()) {
                    facts.refs.push(Ref {
                        kind: RefKind::Construct,
                        qualifier: qualifier.to_owned(),
                        name: name.to_owned(),
                        offset: n.start(),
                        line: line(n),
                        owner: None,
                    });
                }
            }
            _ => {}
        }
        // Patterns match a union case; they do not construct one.
        stack.extend(
            n.children()
                .into_iter()
                .rev()
                .filter(|c| {
                    !(c.ty().ends_with(b"_pattern")
                        || matches!(
                            c.ty(),
                            b"argument_patterns"
                                | b"function_declaration_left"
                                | b"value_declaration_left"
                        ))
                })
                .map(|c| (c, inner.clone(), depth + 1)),
        );
    }
}

// Haskell

fn hs_module(n: Node, src: &[u8]) -> String {
    n.children()
        .into_iter()
        .filter(|c| c.ty() == b"module_id")
        .map(|c| text(c, src))
        .collect::<Vec<_>>()
        .join(".")
}

/// The names an import or export list brings: variables, types,
/// constructors, and `T(..)` for every constructor of `T`. `None` when an
/// entry re-exports a whole module.
/// The names an import or export list brings, and whether it also
/// re-exports a whole module (`module X`), whose names it does not list.
fn hs_items(list: Node, src: &[u8]) -> (Vec<String>, bool) {
    let mut names = Vec::new();
    let mut modules = false;
    for item in list.children() {
        if item.field(b"module").is_some() {
            modules = true;
            continue;
        }
        for c in item.children() {
            match c.ty() {
                b"variable" | b"name" | b"constructor" | b"qualified" => {
                    let id = c.field(b"id").unwrap_or(c);
                    names.push(text(id, src));
                }
                b"children" => {
                    // `T(..)` brings every constructor; `T(A, B)` names them.
                    for child in c.children() {
                        match child.ty() {
                            b"all_names" => names
                                .push(format!("{}(..)", names.last().cloned().unwrap_or_default())),
                            _ => preorder(child, |x| {
                                if matches!(x.ty(), b"constructor" | b"name" | b"variable") {
                                    names.push(text(x, src));
                                }
                                true
                            }),
                        }
                    }
                }
                _ => {}
            }
        }
    }
    (names, modules)
}

fn hs_names(list: Node, src: &[u8]) -> Vec<String> {
    hs_items(list, src).0
}

fn haskell(root: Node, src: &[u8], facts: &mut Facts) {
    if let Some(header) = root.child(b"header") {
        if let Some(module) = header.field(b"module") {
            facts.module = Some(hs_module(module, src));
        }
        // The explicit export list restricts the module's own declarations
        // even beside a `module X` re-export.
        if let Some((names, modules)) = header.field(b"exports").map(|e| hs_items(e, src)) {
            facts.exports = Some(names);
            facts.reexports = modules;
        }
    }
    for import in root
        .child(b"imports")
        .into_iter()
        .flat_map(|i| i.children())
        .filter(|i| i.ty() == b"import")
    {
        let Some(module) = import.field(b"module") else {
            continue;
        };
        let words: Vec<_> = import.all_children().into_iter().map(|c| c.ty()).collect();
        let names = import.field(b"names").map(|list| hs_names(list, src));
        facts.imports.push(Import {
            kind: ImportKind::Module,
            spec: hs_module(module, src),
            alias: import.field(b"alias").map(|a| hs_module(a, src)),
            hiding: words.contains(&&b"hiding"[..]),
            qualified: words.contains(&&b"qualified"[..]),
            names,
            public: false,
            line: line(import),
            scope: 0..usize::MAX,
        });
    }
    let Some(declarations) = root.child(b"declarations") else {
        return;
    };
    for decl in declarations.children() {
        // Type constructors in signatures and annotations are `name` nodes.
        if matches!(decl.ty(), b"function" | b"bind" | b"signature") {
            if let Some(owner) = decl
                .field(b"name")
                .map(|n| std::sync::Arc::<str>::from(text(n, src)))
            {
                preorder(decl, |n| {
                    if n.ty() == b"name" {
                        facts.types.push(Ref {
                            kind: RefKind::Field,
                            qualifier: String::new(),
                            name: text(n, src),
                            offset: n.start(),
                            line: line(n),
                            owner: Some(owner.clone()),
                        });
                    }
                    true
                });
            }
        }
        if !matches!(decl.ty(), b"function" | b"bind") {
            continue;
        }
        // One shared copy of the owner's name for all its references.
        let Some(owner) = decl
            .field(b"name")
            .map(|n| std::sync::Arc::<str>::from(text(n, src)))
        else {
            continue;
        };
        let mut stack = vec![(decl, 0)];
        while let Some((n, depth)) = stack.pop() {
            if depth >= LIMIT {
                continue;
            }
            // Patterns deconstruct a value; they do not construct one.
            let skipped: Vec<_> = [&b"pattern"[..], b"patterns", b"name"]
                .iter()
                .filter_map(|f| n.field(f))
                .map(|c| c.id)
                .collect();
            let reference = match n.ty() {
                b"constructor" => Some((String::new(), text(n, src))),
                b"qualified" => n
                    .field(b"id")
                    .filter(|id| id.ty() == b"constructor")
                    .zip(n.field(b"module"))
                    .map(|(id, m)| (hs_module(m, src), text(id, src))),
                _ => None,
            };
            if let Some((qualifier, name)) = reference {
                facts.refs.push(Ref {
                    kind: RefKind::Construct,
                    qualifier,
                    name,
                    offset: n.start(),
                    line: line(n),
                    owner: Some(owner.clone()),
                });
                continue;
            }
            stack.extend(
                n.children()
                    .into_iter()
                    .rev()
                    .filter(|c| !skipped.contains(&c.id))
                    .map(|c| (c, depth + 1)),
            );
        }
    }
}

// R

fn r_string(n: Node, src: &[u8]) -> Option<String> {
    if n.ty() != b"string" {
        return None;
    }
    n.child(b"string_content").map(|c| text(c, src))
}

/// The function a call names, without a `pkg::` prefix.
pub(super) fn r_callee(call: Node, src: &[u8]) -> Option<&[u8]> {
    let f = call.field(b"function")?;
    match f.ty() {
        b"identifier" => Some(f.text(src)),
        b"namespace_operator" => Some(f.field(b"rhs")?.text(src)),
        _ => None,
    }
}

/// Positional arguments of a call, then named ones, as `(name, value)`.
pub(super) fn r_arguments(call: Node, src: &[u8]) -> Vec<(Option<String>, Node)> {
    call.field(b"arguments")
        .into_iter()
        .flat_map(|a| a.children())
        .filter(|a| a.ty() == b"argument")
        .filter_map(|a| Some((a.field(b"name").map(|n| text(n, src)), a.field(b"value")?)))
        .collect()
}

/// String literals of a value: `"A"` or `c("A", "B")`.
fn r_strings(n: Node, src: &[u8]) -> Vec<String> {
    if let Some(s) = r_string(n, src) {
        return vec![s];
    }
    if n.ty() == b"call" && r_callee(n, src) == Some(b"c") {
        return r_arguments(n, src)
            .into_iter()
            .filter(|(name, _)| name.is_none())
            .filter_map(|(_, v)| r_string(v, src))
            .collect();
    }
    Vec::new()
}

fn r(root: Node, src: &[u8], facts: &mut Facts) {
    let mut locals = HashMap::new();
    preorder(root, |n| {
        if n.ty() != b"call" {
            return true;
        }
        let Some(callee) = r_callee(n, src) else {
            return true;
        };
        let args = r_arguments(n, src);
        let first = args.iter().find(|(name, _)| name.is_none()).map(|a| a.1);
        let reference = |kind, name: String| Ref {
            kind,
            qualifier: String::new(),
            name,
            offset: n.start(),
            line: line(n),
            owner: None,
        };
        // A parameter or local of an enclosing function shadows a plain
        // callee, for `new` and `library` as for a call into a sourced file.
        let plain = n
            .field(b"function")
            .is_some_and(|f| f.ty() == b"identifier");
        if plain && r_shadowed(n, callee, src, &mut locals) {
            return true;
        }
        if plain {
            facts.refs.push(reference(
                RefKind::Call,
                text(n.field(b"function").unwrap(), src),
            ));
        }
        match callee {
            b"library" | b"require" | b"requireNamespace" | b"loadNamespace" => {
                let named = args
                    .iter()
                    .find(|(name, _)| name.as_deref() == Some("package"))
                    .map(|a| a.1);
                let literal_only = args.iter().any(|(name, v)| {
                    name.as_deref() == Some("character.only") && v.text(src) != b"FALSE"
                });
                let spec = named.or(first).and_then(|v| match v.ty() {
                    b"string" => r_string(v, src),
                    b"identifier" if !literal_only && !callee.ends_with(b"Namespace") => {
                        Some(text(v, src))
                    }
                    _ => None,
                });
                if let Some(spec) = spec.filter(|s| !s.is_empty()) {
                    facts.imports.push(Import {
                        kind: ImportKind::Package,
                        spec,
                        alias: None,
                        names: None,
                        hiding: false,
                        qualified: false,
                        public: false,
                        line: line(n),
                        scope: 0..usize::MAX,
                    });
                }
            }
            b"source" | b"sys.source" => {
                let file = args
                    .iter()
                    .find(|(name, _)| name.as_deref() == Some("file"))
                    .map(|a| a.1)
                    .or(first);
                if let Some(spec) = file
                    .and_then(|v| r_string(v, src))
                    .filter(|s| !s.is_empty())
                {
                    facts.imports.push(Import {
                        kind: ImportKind::Path,
                        spec,
                        alias: None,
                        names: None,
                        hiding: false,
                        qualified: false,
                        public: false,
                        line: line(n),
                        scope: 0..usize::MAX,
                    });
                }
            }
            b"new" => {
                let class = args
                    .iter()
                    .find(|(name, _)| name.as_deref() == Some("Class"))
                    .map(|a| a.1)
                    .or(first);
                if let Some(class) = class.and_then(|v| r_string(v, src)) {
                    facts.refs.push(reference(RefKind::Construct, class));
                }
            }
            b"setClass" => {
                // Superclasses: `contains=` and unnamed `representation()` members.
                for (name, value) in &args {
                    let bases = match name.as_deref() {
                        Some("contains") => r_strings(*value, src),
                        Some("representation") | None
                            if value.ty() == b"call"
                                && r_callee(*value, src) == Some(b"representation") =>
                        {
                            r_arguments(*value, src)
                                .into_iter()
                                .filter(|(name, _)| name.is_none())
                                .filter_map(|(_, v)| r_string(v, src))
                                .collect()
                        }
                        _ => Vec::new(),
                    };
                    for base in bases {
                        facts.refs.push(reference(RefKind::Extends, base));
                    }
                }
            }
            _ => {}
        }
        true
    });
}

/// Whether a function enclosing `n` binds `name`: a parameter, or a
/// variable or function assigned anywhere in its body. `locals` caches each
/// function's assigned names by its start byte.
fn r_shadowed(
    mut n: Node,
    name: &[u8],
    src: &[u8],
    locals: &mut HashMap<usize, HashSet<Vec<u8>>>,
) -> bool {
    for _ in 0..LIMIT {
        let Some(parent) = n.parent() else {
            return false;
        };
        n = parent;
        if n.ty() != b"function_definition" {
            continue;
        }
        let parameter = n.field(b"parameters").is_some_and(|ps| {
            ps.children()
                .into_iter()
                .filter_map(|p| p.field(b"name"))
                .any(|p| p.text(src) == name)
        });
        let assigned = locals.entry(n.start()).or_insert_with(|| {
            // Assignments in the body, not in a nested function, which has
            // its own locals; a nested `<<-` still assigns out here.
            let mut names = HashSet::new();
            if let Some(body) = n.field(b"body") {
                let mut stack = vec![(body, false)];
                while let Some((x, nested)) = stack.pop() {
                    if x.ty() == b"binary_operator" {
                        let target = match x.field(b"operator").map(|o| o.text(src)) {
                            Some(b"<-" | b"=") if !nested => x.field(b"lhs"),
                            Some(b"->") if !nested => x.field(b"rhs"),
                            Some(b"<<-") => x.field(b"lhs"),
                            Some(b"->>") => x.field(b"rhs"),
                            _ => None,
                        };
                        if let Some(t) = target.filter(|t| t.ty() == b"identifier") {
                            names.insert(t.text(src).to_vec());
                        }
                    }
                    let nested = nested || x.ty() == b"function_definition";
                    if stack.len() < LIMIT as usize {
                        stack.extend(x.children().into_iter().map(|c| (c, nested)));
                    }
                }
            }
            names
        });
        if parameter || assigned.contains(name) {
            return true;
        }
    }
    false
}

// Protocol Buffers

fn protobuf(root: Node, src: &[u8], facts: &mut Facts) {
    preorder(root, |n| {
        match n.ty() {
            b"package" => {
                if let Some(name) = n.child(b"full_ident") {
                    facts.module = Some(text(name, src).split_whitespace().collect());
                }
            }
            b"import" => {
                if let Some(path) = n.field(b"path").and_then(|p| {
                    let raw = text(p, src);
                    let raw = raw.trim();
                    let unquoted = raw
                        .strip_prefix('"')
                        .and_then(|r| r.strip_suffix('"'))
                        .or_else(|| raw.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))?;
                    Some(unquoted.to_owned())
                }) {
                    facts.imports.push(Import {
                        kind: ImportKind::Path,
                        spec: path,
                        alias: None,
                        names: None,
                        hiding: false,
                        qualified: false,
                        public: n.all_children().iter().any(|c| c.ty() == b"public"),
                        line: line(n),
                        scope: 0..usize::MAX,
                    });
                }
            }
            b"field" | b"map_field" | b"oneof_field" => {
                if let Some(ty) = n
                    .child(b"type")
                    .and_then(|t| t.child(b"message_or_enum_type"))
                {
                    facts.refs.push(proto_ref(RefKind::Field, ty, src));
                }
            }
            b"rpc" => {
                let types: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"message_or_enum_type")
                    .collect();
                for (ty, kind) in types.into_iter().zip([RefKind::Param, RefKind::Return]) {
                    facts.refs.push(proto_ref(kind, ty, src));
                }
                return false;
            }
            _ => {}
        }
        true
    });
}

fn proto_ref(kind: RefKind, ty: Node, src: &[u8]) -> Ref {
    let name: String = text(ty, src).split_whitespace().collect();
    Ref {
        kind,
        qualifier: String::new(),
        name,
        offset: ty.start(),
        line: line(ty),
        owner: None,
    }
}
