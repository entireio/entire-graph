//! Bind member owners against the complete request. Published symbol rows
//! carry lexical parents. Only the later passes see these resolved parents.
use super::{Position, Store};
use crate::{
    model::{Evidence, Inventory, Relation, SharedText, Symbol},
    symbols::{directory, emit_structure},
};
use std::collections::HashMap;

fn choose<'a>(inv: &'a Inventory, bucket: &[Position], member: &Symbol) -> Option<&'a Symbol> {
    if let [only] = bucket {
        return Some(only.symbol(inv));
    }
    // A second candidate at the winning priority makes the result
    // ambiguous. Never widen an ambiguous file match to its directory.
    let mut local = None;
    let mut sibling = None;
    let mut ambiguous = false;
    let dir = directory(&member.file_path);
    for candidate in bucket.iter().map(|pos| pos.symbol(inv)) {
        if member.file_path == candidate.file_path {
            if local.replace(candidate).is_some() {
                return None;
            }
        } else if local.is_none() && !ambiguous && directory(&candidate.file_path) == dir {
            ambiguous = sibling.replace(candidate).is_some();
        }
    }
    local.or(if ambiguous { None } else { sibling })
}

impl Store {
    pub(in crate::next) fn structural(&self, inv: &mut Inventory, emit: &mut dyn FnMut(Relation)) {
        let mut partials = HashMap::with_capacity(self.partials.len());
        for (pos, key) in &self.partials {
            partials.insert(pos.symbol(inv).id.as_str(), self.anchors[key]);
        }
        let mut owners = self.owners.iter().peekable();
        let mut updates = Vec::new();
        let mut ids = HashMap::<&str, SharedText>::new();
        for (file, f) in inv.files.iter().enumerate() {
            for (ordinal, s) in f.symbols.iter().enumerate() {
                let mut container = s.container_id.as_str();
                let mut scope = "file";
                let anchor = partials.get(container).map(|pos| pos.symbol(inv));
                let owner = owners
                    .next_if(|(pos, _)| pos.file as usize == file && pos.symbol as usize == ordinal)
                    .and_then(|(_, name)| self.types.get(name))
                    .and_then(|bucket| choose(inv, bucket, s))
                    .filter(|owner| owner.id != s.id);
                if let Some(target) = anchor.or(owner).filter(|target| target.id != container) {
                    container = target.id.as_str();
                    if target.file_path != s.file_path {
                        scope = "module";
                    }
                    let id = ids
                        .entry(container)
                        .or_insert_with(|| SharedText::from(container));
                    updates.push((file, ordinal, id.clone()));
                }
                emit_structure(f, s, container, scope, false, emit);
                if !container.is_empty() && s.kind == "tool" {
                    emit(Relation {
                        from_id: container.to_owned(),
                        to_id: s.id.clone(),
                        kind: "HANDLES_TOOL".into(),
                        evidence: vec![Evidence::symbol("symbol_body", s, &s.qualified_name)],
                        confidence: 0.85,
                        reason: "tool boundary inferred from handler symbol body".into(),
                        relation_scope: "file".into(),
                        resolution: "pattern".into(),
                        target_kind: "symbol".into(),
                        ..Default::default()
                    });
                }
            }
        }
        for (file, ordinal, id) in updates {
            inv.files[file].symbols[ordinal].container_id = id;
        }
    }
}
