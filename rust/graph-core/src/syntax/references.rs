//! Cross-file references for Protocol Buffers, read from each file's syntax
//! tree: the package a file declares, its imports, and the names it uses as
//! a type. Resolution against declarations happens in `edges::references`.
use super::*;

#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// The Protocol Buffers package.
    pub module: Option<String>,
    pub imports: Vec<Import>,
    pub refs: Vec<Ref>,
}

#[derive(Debug)]
pub(crate) struct Import {
    pub spec: String,
    /// `import public`.
    pub public: bool,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefKind {
    Field,
    Param,
    Return,
}

#[derive(Debug)]
pub(crate) struct Ref {
    pub kind: RefKind,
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

/// Parses a Protocol Buffers file and reads its references. `None` when the
/// parse fails; the declaration pass reports parse failures.
pub(crate) fn facts(language: &str, src: &[u8]) -> Option<Facts> {
    if language != "Protocol Buffers" {
        return None;
    }
    let (authored, masked, injected) = proto::masked(src);
    let mut parser = Parser::new(unsafe { tree_sitter_proto() });
    let tree = parser.parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    // Names come from the authored bytes: the mask rewrites `optional` and
    // `required`, which can also be package or message names.
    let text = if authored.len() == masked.len() {
        &authored
    } else {
        &masked
    };
    protobuf(root, text, &mut facts);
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
        name,
        offset: ty.start(),
        line: line(ty),
    }
}
