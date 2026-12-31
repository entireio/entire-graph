//! Cross-file references for Protocol Buffers, read from each file's syntax
//! tree: the package a file declares, its imports, and the names it uses as
//! a type. Resolution against declarations happens in `edges::references`.
use super::*;

#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// The Protocol Buffers package.
    pub module: Option<String>,
    /// The package could not be read as a dotted name, so nothing in the
    /// file can be placed in a scope.
    pub opaque: bool,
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
pub(crate) fn facts(file: &File) -> Option<Facts> {
    if file.language != "Protocol Buffers" {
        return None;
    }
    if let Some(crate::next::Projection::Proto(slot)) = file.projection() {
        if let Some(facts) = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            return Some(*facts);
        }
    }
    let src = &file.content;
    let (authored, masked, injected) = proto::masked(src);
    let mut parser = Parser::new(unsafe { tree_sitter_proto() });
    let tree = parser.parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    debug_assert_eq!(authored.len(), masked.len());
    let mut facts = from_tree(root, &authored);
    facts.restore_offsets(injected);
    Some(facts)
}

pub(super) fn from_tree(root: Node, authored: &[u8]) -> Facts {
    let mut facts = Facts::default();
    // Names come from the authored bytes: the mask rewrites `optional` and
    // `required`, which can also be package or message names, in place.
    protobuf(root, authored, &mut facts);
    facts
}

impl Facts {
    pub(super) fn restore_offsets(&mut self, injected: usize) {
        if injected > 0 {
            // Report positions in the authored source, after the synthetic line.
            for r in &mut self.refs {
                r.offset = r.offset.saturating_sub(injected);
                r.line = r.line.saturating_sub(1);
            }
            for i in &mut self.imports {
                i.line = i.line.saturating_sub(1);
            }
        }
    }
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
                let module = n
                    .child(b"full_ident")
                    .filter(|_| !n.has_error())
                    .and_then(|name| dotted(name, src))
                    .filter(|m| !m.starts_with('.'));
                match module {
                    Some(module) => facts.module = Some(module),
                    None => facts.opaque = true,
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
                    facts.refs.extend(proto_ref(RefKind::Field, ty, src));
                }
            }
            b"rpc" => {
                let types: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| c.ty() == b"message_or_enum_type")
                    .collect();
                for (ty, kind) in types.into_iter().zip([RefKind::Param, RefKind::Return]) {
                    facts.refs.extend(proto_ref(kind, ty, src));
                }
                return false;
            }
            _ => {}
        }
        true
    });
}

/// A dotted name read from its identifier and dot tokens, leaving comments
/// out: `a.b`, or `.a.b` from the root. `None` for anything else.
fn dotted(n: Node, src: &[u8]) -> Option<String> {
    if n.has_error() {
        return None;
    }
    let mut name = String::new();
    let mut want_ident = true;
    for (i, c) in n.all_children().into_iter().enumerate() {
        match c.ty() {
            b"comment" => {}
            b"." if i == 0 || !want_ident => {
                name.push('.');
                want_ident = true;
            }
            b"identifier" if want_ident => {
                name.push_str(std::str::from_utf8(c.text(src)).ok()?);
                want_ident = false;
            }
            _ => return None,
        }
    }
    (!want_ident).then_some(name)
}

/// A type reference, or `None` when its name is not a clean dotted name.
fn proto_ref(kind: RefKind, ty: Node, src: &[u8]) -> Option<Ref> {
    Some(Ref {
        kind,
        name: dotted(ty, src)?,
        offset: ty.start(),
        line: line(ty),
    })
}
