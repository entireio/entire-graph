//! Cross-file references for Clojure, F#, Haskell, R and Protocol Buffers,
//! read from each file's syntax tree: the module a file declares, its
//! imports, and the names its code constructs, calls, extends or uses as a
//! type. Resolution against declarations happens in `edges::references`.
use super::*;

#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// The Clojure namespace, Haskell module or Protocol Buffers package.
    pub module: Option<String>,
    /// F# namespaces and modules, by full name, with their byte range.
    pub scopes: Vec<Scope>,
    pub imports: Vec<Import>,
    pub refs: Vec<Ref>,
}

#[derive(Debug)]
pub(crate) struct Scope {
    pub name: String,
    pub span: std::ops::Range<usize>,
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
    pub owner: Option<String>,
}

fn line(n: Node) -> usize {
    unsafe { ts_node_start_point(n).row as usize + 1 }
}

fn text(n: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(n.text(src)).into_owned()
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
                            clj_libspec(spec, "", keyword == "use", src, facts);
                        }
                    }
                }
            }
            Some(head @ ("require" | "use")) => {
                for arg in clj_values(form).into_iter().skip(1) {
                    if arg.ty() == b"quoting_lit" {
                        if let Some(spec) = arg.field(b"value") {
                            clj_libspec(spec, "", head == "use", src, facts);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // Quoted, commented and discarded forms do not run; unquotes inside a
    // syntax quote do.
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
        if name.is_empty() || ns.is_empty() && clj_bound(n, &name, src) {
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
/// `[a b [c :as d]]` naming `a.b` and `a.c`.
fn clj_libspec(spec: Node, prefix: &str, all: bool, src: &[u8], facts: &mut Facts) {
    let full = |name: &str| {
        if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}.{name}")
        }
    };
    match spec.ty() {
        b"sym_lit" => {
            if let Some((_, name)) = clj_sym(spec, src).filter(|s| s.0.is_empty()) {
                facts.imports.push(Import {
                    kind: ImportKind::Module,
                    spec: full(&name),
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
                return;
            };
            let prefix_list = values
                .get(1)
                .is_some_and(|n| matches!(n.ty(), b"sym_lit" | b"vec_lit" | b"list_lit"));
            if prefix_list {
                for nested in values.into_iter().skip(1) {
                    clj_libspec(nested, &full(&name), all, src, facts);
                }
                return;
            }
            let (mut alias, mut names) = (None, None);
            let mut i = 1;
            while i + 1 < values.len() {
                match clj_keyword(values[i], src).as_deref() {
                    Some("as") => alias = clj_sym(values[i + 1], src).map(|s| s.1),
                    Some("refer") => {
                        names = Some(if values[i + 1].ty() == b"vec_lit" {
                            clj_values(values[i + 1])
                                .into_iter()
                                .filter_map(|n| clj_sym(n, src).map(|s| s.1))
                                .collect()
                        } else {
                            // `:refer :all` refers every public var.
                            Vec::new()
                        });
                    }
                    _ => {}
                }
                i += 2;
            }
            let refer_all = names.as_ref().is_some_and(Vec::is_empty);
            let qualified = !all && names.is_none();
            facts.imports.push(Import {
                kind: ImportKind::Module,
                spec: full(&name),
                alias,
                names: if all || refer_all { None } else { names },
                hiding: false,
                qualified,
                public: false,
                line: line(spec),
                scope: 0..usize::MAX,
            });
        }
        _ => {}
    }
}

/// Whether an enclosing function parameter or local binding names `name`.
fn clj_bound(mut n: Node, name: &str, src: &[u8]) -> bool {
    let binds = |v: Node, every_other: bool| {
        clj_values(v)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !every_other || i % 2 == 0)
            .any(|(_, s)| clj_sym(s, src).is_some_and(|(ns, s)| ns.is_empty() && s == name))
    };
    for _ in 0..LIMIT {
        let Some(parent) = n.parent() else {
            return false;
        };
        n = parent;
        let Some(head) = clj_head(n, src) else {
            continue;
        };
        let values = clj_values(n);
        let bound = match head.as_str() {
            "defn" | "defn-" | "fn" | "defmacro" | "defmethod" => values
                .iter()
                .skip(1)
                .take(3)
                .filter(|v| v.ty() == b"vec_lit")
                .any(|v| binds(*v, false)),
            "let" | "loop" | "binding" | "for" | "doseq" | "when-let" | "if-let" | "when-some"
            | "if-some" | "with-open" | "dotimes" => values
                .get(1)
                .is_some_and(|v| v.ty() == b"vec_lit" && binds(*v, true)),
            _ => false,
        };
        if bound {
            return true;
        }
    }
    false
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

fn haskell(root: Node, src: &[u8], facts: &mut Facts) {
    if let Some(module) = root.child(b"header").and_then(|h| h.field(b"module")) {
        facts.module = Some(hs_module(module, src));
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
        let names = import.field(b"names").map(|list| {
            let mut names = Vec::new();
            for item in list
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"import_name")
            {
                for c in item.children() {
                    match c.ty() {
                        b"variable" | b"name" | b"constructor" => names.push(text(c, src)),
                        b"children" => {
                            // `T(..)` brings every constructor; `T(A, B)` names them.
                            for child in c.children() {
                                match child.ty() {
                                    b"all_names" => names.push(format!(
                                        "{}(..)",
                                        names.last().cloned().unwrap_or_default()
                                    )),
                                    _ => preorder(child, |x| {
                                        if matches!(x.ty(), b"constructor" | b"name" | b"variable")
                                        {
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
            names
        });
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
        if !matches!(decl.ty(), b"function" | b"bind") {
            continue;
        }
        let Some(owner) = decl.field(b"name").map(|n| text(n, src)) else {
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
        // A plain call can reach a function defined in a sourced file,
        // unless a parameter of an enclosing function shadows it.
        let plain = n
            .field(b"function")
            .is_some_and(|f| f.ty() == b"identifier");
        if plain && !r_parameter(n, callee, src) {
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

/// Whether a parameter of a function enclosing `n` is named `name`.
fn r_parameter(mut n: Node, name: &[u8], src: &[u8]) -> bool {
    for _ in 0..LIMIT {
        let Some(parent) = n.parent() else {
            return false;
        };
        n = parent;
        if n.ty() == b"function_definition"
            && n.field(b"parameters").is_some_and(|ps| {
                ps.children()
                    .into_iter()
                    .filter_map(|p| p.field(b"name"))
                    .any(|p| p.text(src) == name)
            })
        {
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
