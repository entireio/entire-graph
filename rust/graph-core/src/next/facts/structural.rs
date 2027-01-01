//! Bind member owners against the complete request. Published symbol rows
//! carry lexical parents. Only the later passes see these resolved parents.
mod cache;
pub(crate) use cache::Bindings;
use cache::{Change, Dependencies};

use super::{Position, Store};
use crate::edges::rust_world;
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
    pub(in crate::next) fn structural(
        &self,
        inv: &mut Inventory,
        emit: &mut dyn FnMut(Relation),
    ) -> rust_world::Parsed {
        let ambiguous: Vec<_> = self
            .owners
            .iter()
            .filter_map(|(pos, name)| {
                let member = pos.symbol(inv);
                (member.language == "Rust"
                    && member.kind == "method"
                    && self.types.get(name)?.len() > 1)
                    .then_some((pos.file as usize, pos.symbol as usize))
            })
            .collect();
        let mut parsed = rust_world::Parsed::default();
        let rust_owners = if ambiguous.is_empty() {
            HashMap::new()
        } else {
            rust_world::owners(inv, &ambiguous, &mut parsed)
        };
        let mut partials = HashMap::with_capacity(self.partials.len());
        for (pos, key) in &self.partials {
            partials.insert(pos.symbol(inv).id.as_str(), *key);
        }
        let mut dependencies = inv
            .files
            .iter()
            .any(|f| f.resolution.is_some())
            .then(|| Dependencies::new(self, inv));
        let mut remaining = self.owners.as_slice();
        let mut updates = Vec::new();
        let mut ranges = Vec::new();
        let mut ids = HashMap::<&str, SharedText>::new();
        for (file, f) in inv.files.iter().enumerate() {
            let (members, rest) =
                remaining.split_at(remaining.partition_point(|(pos, _)| pos.file as usize == file));
            remaining = rest;
            let mut owners = members.iter().peekable();
            // A sibling module may change the path of an impl without
            // changing the names in the local structural stamp.
            let path_dependent = ambiguous.binary_search_by_key(&file, |&(f, _)| f).is_ok();
            let mut slot = f
                .resolution
                .as_deref()
                .filter(|_| !path_dependent)
                .and_then(|state| {
                    let stamp = dependencies
                        .as_mut()?
                        .stamp(inv, self, f, members, &partials)?;
                    let saved = state
                        .structural
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    Some((state, stamp, saved))
                });
            let mut replay = slot
                .as_ref()
                .and_then(|(_, stamp, saved)| saved.lookup(stamp))
                .map(|changes| changes.iter().peekable());
            let hit = replay.is_some();
            let start = updates.len();
            for (ordinal, s) in f.symbols.iter().enumerate() {
                let change = if let Some(saved) = replay.as_mut() {
                    saved
                        .next_if(|item| item.ordinal as usize == ordinal)
                        .cloned()
                } else {
                    let anchor = partials
                        .get(s.container_id.as_str())
                        .map(|key| self.anchors[key].symbol(inv));
                    let owner = owners
                        .next_if(|(pos, _)| pos.symbol as usize == ordinal)
                        .and_then(|(_, name)| self.types.get(name))
                        .and_then(|bucket| {
                            rust_owners
                                .get(&(file, ordinal))
                                .map(|&(fi, si)| &inv.files[fi as usize].symbols[si as usize])
                                .or_else(|| choose(inv, bucket, s))
                        })
                        .filter(|owner| owner.id != s.id);
                    anchor
                        .or(owner)
                        .filter(|target| target.id != s.container_id)
                        .map(|target| {
                            let id = target.id.as_str();
                            Change {
                                ordinal: ordinal as u32,
                                target: ids
                                    .entry(id)
                                    .or_insert_with(|| SharedText::from(id))
                                    .clone(),
                                module: target.file_path != s.file_path,
                            }
                        })
                };
                let (container, scope) = if let Some(change) = &change {
                    (
                        change.target.as_str(),
                        if change.module { "module" } else { "file" },
                    )
                } else {
                    (s.container_id.as_str(), "file")
                };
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
                if let Some(change) = change {
                    updates.push(change);
                }
            }
            if !hit {
                if let Some((state, stamp, saved)) = &mut slot {
                    saved.save(state, *stamp, &updates[start..]);
                }
            }
            if updates.len() > start {
                ranges.push((file, start..updates.len()));
            }
        }
        for (file, range) in ranges {
            for update in &updates[range] {
                inv.files[file].symbols[update.ordinal as usize].container_id =
                    update.target.clone();
            }
        }
        parsed
    }
}
