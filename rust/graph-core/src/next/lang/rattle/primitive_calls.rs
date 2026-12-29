//! The core library declares inherent members directly on primitive types.
//! A builtin's declaration can be in any registered module, so wait until
//! the module tree and competing implementations are known before binding.
use super::super::exports;
use super::{File, HashMap, HashSet, Method, Node, Scope};

const BUILTINS: [&str; 3] = ["f32", "f64", "char"];

#[derive(Clone, Copy)]
pub(super) struct Receiver<'a> {
    ty: &'a str,
    by_value: bool,
}

impl<'a> Receiver<'a> {
    pub(super) fn qualified(path: Node, src: &'a [u8]) -> Option<Self> {
        let ty = std::str::from_utf8(path.text(src)).ok()?;
        BUILTINS.contains(&ty).then_some(Self {
            ty,
            by_value: false,
        })
    }

    pub(super) fn value(ty: Node, src: &'a [u8]) -> Option<Self> {
        if ty.ty() != b"primitive_type" {
            return None;
        }
        Some(Self {
            by_value: true,
            ..Self::qualified(ty, src)?
        })
    }
}

#[derive(Default)]
pub(super) struct Index<'a> {
    hidden: HashSet<(&'a str, &'a str)>,
    pending: Vec<(Receiver<'a>, Method<'a>)>,
    methods: HashMap<(&'a str, &'a str, &'a str), Option<(bool, Method<'a>)>>,
}

fn inherent<'a>(n: Node, src: &'a [u8]) -> Option<(Receiver<'a>, usize)> {
    let imp = n.parent()?.parent()?;
    if imp.ty() != b"impl_item"
        || imp.parent()?.ty() != b"source_file"
        || imp.field(b"trait").is_some()
        || imp.field(b"type_parameters").is_some()
        || imp.child(b"where_clause").is_some()
        || n.field(b"type_parameters").is_some()
        || n.child(b"where_clause").is_some()
        || !matches!(
            n.child(b"visibility_modifier")?.text(src),
            b"pub" | b"pub(crate)"
        )
    {
        return None;
    }
    let mut receiver = Receiver::value(imp.field(b"type")?, src)?;
    receiver.by_value = false;
    let mut count = 0;
    for param in n.field(b"parameters")?.children() {
        match param.ty() {
            b"line_comment" | b"block_comment" => (),
            b"self_parameter" if count == 0 && param.text(src) == b"self" => {
                receiver.by_value = true
            }
            b"parameter" => count += 1,
            _ => return None,
        }
    }
    Some((receiver, count))
}

// The grammar keeps outer attributes next to the item they annotate.
// Do not treat a conditional impl or method as definitely available.
fn conditional(items: &[Node], src: &[u8], skip: &mut HashSet<usize>) {
    let mut guarded = false;
    for item in items {
        match item.ty() {
            b"line_comment" | b"block_comment" => continue,
            b"attribute_item" => {
                guarded |= item
                    .child(b"attribute")
                    .and_then(|a| a.child(b"identifier"))
                    .is_some_and(|a| matches!(a.text(src), b"cfg" | b"cfg_attr"));
                continue;
            }
            b"impl_item"
                if item
                    .field(b"type")
                    .is_some_and(|ty| ty.ty() == b"primitive_type") =>
            {
                if let Some(body) = item.field(b"body") {
                    conditional(&body.children(), src, skip);
                }
            }
            _ => (),
        }
        if std::mem::take(&mut guarded) {
            skip.insert(item.start());
        }
    }
}

impl<'a> Index<'a> {
    pub(super) fn module(
        &mut self,
        file: &'a File,
        tree: Node,
        headers: &[(usize, Node)],
        scopes: &[Scope],
    ) {
        let src = &file.content;
        // Imports are visible before their textual declaration. A file with
        // any competing type binding is outside this deliberately small pass.
        let items = tree.children();
        for ty in BUILTINS {
            if scopes
                .iter()
                .any(|s| s.wildcard_import || s.names.contains_key(ty))
                || items.iter().any(|item| {
                    item.field(b"name")
                        .is_some_and(|name| name.text(src) == ty.as_bytes())
                })
            {
                self.hidden.insert((&file.path, ty));
            }
        }
        let mut skip = HashSet::new();
        conditional(&items, src, &mut skip);
        for &(index, n) in headers {
            if let Some((receiver, arity)) = inherent(n, src) {
                if !skip.contains(&n.start())
                    && !n
                        .parent()
                        .and_then(Node::parent)
                        .is_some_and(|imp| skip.contains(&imp.start()))
                    && !self.hidden.contains(&(&file.path, receiver.ty))
                {
                    self.pending.push((
                        receiver,
                        Method {
                            symbol: &file.symbols[index],
                            returns: None,
                            arity,
                        },
                    ));
                }
            }
        }
    }

    pub(super) fn prepare(&mut self, modules: &exports::Index<'a>) {
        for (receiver, method) in self.pending.drain(..) {
            if let Some(root) = modules.registered_root(&method.symbol.file_path) {
                self.methods
                    .entry((root, receiver.ty, &method.symbol.name))
                    .and_modify(|m| *m = None)
                    .or_insert(Some((receiver.by_value, method)));
            }
        }
    }

    pub(super) fn lookup(
        &self,
        modules: &exports::Index<'a>,
        path: &str,
        receiver: Receiver<'a>,
        name: &'a str,
    ) -> Option<&Method<'a>> {
        if self.hidden.contains(&(path, receiver.ty)) {
            return None;
        }
        let root = modules.registered_root(path)?;
        let (by_value, method) = self.methods.get(&(root, receiver.ty, name))?.as_ref()?;
        (*by_value == receiver.by_value).then_some(method)
    }
}
