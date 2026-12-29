//! Only the defining crate has a provable prelude without a dependency
//! model. Its language item is consulted after lexical and module lookup.
use super::super::{line, Evidence};
use super::{spelling, Index, Node, Relation, Scope, Symbol};

pub(super) fn language_item(tree: Node, src: &[u8]) -> Option<String> {
    let mut prelude = None;
    let mut marked = false;
    let mut guarded = false;
    for item in tree.children() {
        match item.ty() {
            b"line_comment" | b"block_comment" => continue,
            b"extern_crate_declaration" => return None,
            b"attribute_item" | b"inner_attribute_item" => {
                let attr = item.child(b"attribute")?;
                match attr.child(b"identifier")?.text(src) {
                    b"lang" if attr.field(b"value")?.text(src) == b"\"prelude\"" => {
                        if marked || prelude.is_some() {
                            return None;
                        }
                        marked = true;
                    }
                    b"unconfined" => return None,
                    b"cfg" | b"cfg_attr" | b"path" => guarded = true,
                    _ => (),
                }
                continue;
            }
            _ => (),
        }
        if marked {
            if guarded || item.ty() != b"mod_item" || item.field(b"body").is_some() {
                return None;
            }
            prelude = Some(spelling(item.field(b"name")?, src));
            marked = false;
        }
        guarded = false;
    }
    prelude
}

struct Site<'a> {
    owner: &'a Symbol,
    name: &'a str,
    offset: usize,
    line: usize,
    arity: usize,
}

#[derive(Default)]
pub(super) struct Calls<'a> {
    pending: Vec<(usize, Site<'a>)>,
    sites: Vec<Site<'a>>,
}

impl<'a> Calls<'a> {
    pub(super) fn observe(
        &mut self,
        n: Node,
        name: Node,
        src: &'a [u8],
        owner: &'a Symbol,
        scope: usize,
        arity: usize,
    ) -> Option<()> {
        // Require an ordinary call in this function body. Token trees and
        // compiler-generated calls have no such site in the outer grammar.
        let mut parent = n.parent()?;
        while parent.ty() != b"function_item" {
            if matches!(
                parent.ty(),
                b"closure_expression" | b"const_item" | b"static_item" | b"macro_invocation"
            ) {
                return None;
            }
            parent = parent.parent()?;
        }
        if parent.start() != owner.source_start_byte || n.start() < parent.field(b"body")?.start() {
            return None;
        }
        self.pending.push((
            scope,
            Site {
                owner,
                name: std::str::from_utf8(name.text(src)).ok()?,
                offset: name.start(),
                line: line(name),
                arity,
            },
        ));
        Some(())
    }

    pub(super) fn finish_scope(&mut self, scopes: &[Scope]) {
        // A later use or local item hides earlier calls in the block.
        // A pattern binding is visible only after its initializer.
        'site: for (mut i, site) in self.pending.drain(..) {
            loop {
                let scope = &scopes[i];
                if scope.wildcard_import
                    || scope.names.contains_key(site.name)
                    || scope
                        .locals
                        .get(site.name)
                        .is_some_and(|&at| at <= site.offset)
                {
                    continue 'site;
                }
                if i == 0 {
                    self.sites.push(site);
                    break;
                }
                let Some(parent) = scope.parent else {
                    continue 'site;
                };
                i = parent;
            }
        }
    }

    pub(super) fn resolve(&self, modules: &Index<'a>, emit: &mut dyn FnMut(Relation)) {
        for site in &self.sites {
            let from = site.owner;
            let Some(root) = modules
                .registered_root(&from.file_path)
                .and_then(|path| modules.at(path))
            else {
                continue;
            };
            let Some(prelude) = root.prelude.as_ref().filter(|p| root.children.contains(*p)) else {
                continue;
            };
            let dir = format!("{}/{prelude}", root.root);
            let Some(via) = modules.at(&dir) else {
                continue;
            };
            let Some(Some(spec)) = via.imports.get(site.name) else {
                continue;
            };
            if !via.exports.contains(site.name) || !spec.first().is_some_and(|s| s == "crate") {
                continue;
            }
            let Some((_, dest, name)) = modules.target(&dir, spec) else {
                continue;
            };
            let Some(&(to, arity)) = dest.functions.get(name) else {
                continue;
            };
            if site.arity != arity || from.file_path == to.file_path {
                continue;
            }
            emit(Relation {
                from_id: from.id.clone(),
                to_id: to.id.clone(),
                kind: "CALLS".into(),
                confidence: 0.92,
                reason: "Rattle bare call resolves through the crate's prelude language item"
                    .into(),
                relation_scope: "module".into(),
                resolution: "import_resolved".into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new(
                    "call_site",
                    &from.file_path,
                    site.line,
                    site.line,
                    site.name,
                )],
                ..Default::default()
            });
        }
    }
}
