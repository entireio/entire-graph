//! Cross-file references for R and Protocol Buffers,
//! read from each file's syntax tree: the module a file declares, its
//! imports, and the names its code constructs, calls, extends or uses as a
//! type. Resolution against declarations happens in `edges::references`.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// The Protocol Buffers package.
    pub module: Option<String>,
    pub imports: Vec<Import>,
    pub refs: Vec<Ref>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportKind {
    /// An installed package, never a workspace file.
    Package,
    /// A file named by its path.
    Path,
}

#[derive(Debug)]
pub(crate) struct Import {
    pub kind: ImportKind,
    pub spec: String,
    /// Protocol Buffers `import public`.
    pub public: bool,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefKind {
    Call,
    Construct,
    Extends,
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
        "R" => (grammar_for(language, "", false, false)?.1, src.into()),
        _ => return None,
    };
    let mut parser = Parser::new(grammar);
    let tree = parser.parse(&text)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    match language {
        "Protocol Buffers" => protobuf(root, &text, &mut facts),
        _ => r(root, &text, &mut facts),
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
                        public: false,
                        line: line(n),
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
                        public: false,
                        line: line(n),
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
                        public: n.all_children().iter().any(|c| c.ty() == b"public"),
                        line: line(n),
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
    }
}
