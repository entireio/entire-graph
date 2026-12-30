//! Bind member owners against the complete request. Published symbol rows
//! carry lexical parents. Only the later passes see these resolved parents.
mod cache;
pub(crate) use cache::Bindings;
use cache::{Change, Dependencies};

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

// Resolve unbound member occurrences as one ordered join. Interned names are
// request-local and dense. Reserve separate slots for Pascal and exact names.
// File and directory identity come from the symbol path just as in choose().
#[cfg(metal_gpu)]
fn owner_join(store: &Store, inv: &Inventory) -> Option<Vec<Option<Position>>> {
    use super::TypeName;
    use crate::next::{gpu, intern::Name};

    if !gpu::select(store.owners.len(), 16_384) || store.types.is_empty() {
        return None;
    }
    // Bound host scratch before building any tables. A sparse intern space
    // (e.g. names used only by partial declarations) gets a compact remap.
    const MAX_ROWS: usize = 1 << 20;
    if store.owners.len() > MAX_ROWS || store.types.len() > MAX_ROWS {
        return None;
    }
    let type_count = store.types.values().map(Vec::len).sum::<usize>();
    if type_count > MAX_ROWS {
        return None;
    }
    fn key(name: TypeName<Name>) -> Option<u32> {
        let (id, folded) = match name {
            TypeName::Exact(Name(id)) => (id, 0),
            TypeName::Folded(Name(id)) => (id, 1),
        };
        Some(id.checked_mul(2)? + folded)
    }
    let mut paths = HashMap::new();
    let mut dirs = HashMap::new();
    let mut location = |pos: Position| {
        let path = pos.symbol(inv).file_path.as_str();
        let file = paths.len() as u32;
        let dir = dirs.len() as u32;
        [
            *paths.entry(path).or_insert(file),
            *dirs.entry(directory(path)).or_insert(dir),
        ]
    };
    let sparse = store
        .types
        .keys()
        .any(|&name| key(name).is_none_or(|slot| slot as usize >= 2 * MAX_ROWS));
    let mut remap = HashMap::new();
    let mut ranges = Vec::new();
    let mut types = Vec::with_capacity(type_count);
    let mut positions = Vec::with_capacity(type_count);
    for (&name, bucket) in &store.types {
        let slot = if sparse {
            let slot = remap.len();
            remap.insert(name, slot as u32);
            slot
        } else {
            key(name)? as usize
        };
        if slot >= ranges.len() {
            ranges.resize(slot + 1, [0, 0]);
        }
        let first = types.len();
        for &pos in bucket {
            positions.push(pos);
            types.push(location(pos));
        }
        ranges[slot] = [first as u32, types.len() as u32];
    }
    // An absent name outside the range reads this final empty bucket.
    let empty = u32::try_from(ranges.len()).ok()?;
    ranges.push([0, 0]);
    let mut queries = Vec::with_capacity(store.owners.len());
    for &(pos, name) in &store.owners {
        let [file, dir] = location(pos);
        let slot = if sparse {
            remap.get(&name).copied().unwrap_or(empty)
        } else {
            key(name)?.min(empty)
        };
        queries.push([slot, file, dir, 0]);
    }
    let answers = gpu::resolution::owners(&ranges, &types, &queries)?;
    Some(
        answers
            .into_iter()
            .map(|answer| answer.checked_sub(1).map(|id| positions[id as usize]))
            .collect(),
    )
}

impl Store {
    pub(in crate::next) fn structural(&self, inv: &mut Inventory, emit: &mut dyn FnMut(Relation)) {
        let mut partials = HashMap::with_capacity(self.partials.len());
        for (pos, key) in &self.partials {
            partials.insert(pos.symbol(inv).id.as_str(), *key);
        }
        let mut dependencies = inv
            .files
            .iter()
            .any(|f| f.resolution.is_some())
            .then(|| Dependencies::new(self, inv));
        #[cfg(metal_gpu)]
        let joined = dependencies
            .is_none()
            .then(|| owner_join(self, inv))
            .flatten();
        let mut remaining = self.owners.as_slice();
        let mut updates = Vec::new();
        let mut ranges = Vec::new();
        let mut ids = HashMap::<&str, SharedText>::new();
        for (file, f) in inv.files.iter().enumerate() {
            #[cfg(metal_gpu)]
            let first = self.owners.len() - remaining.len();
            let (members, rest) =
                remaining.split_at(remaining.partition_point(|(pos, _)| pos.file as usize == file));
            remaining = rest;
            let mut owners = members.iter().enumerate().peekable();
            let mut slot = f.resolution.as_deref().and_then(|state| {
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
                        .next_if(|(_, (pos, _))| pos.symbol as usize == ordinal)
                        .and_then(|(_index, (_, name))| {
                            #[cfg(metal_gpu)]
                            if let Some(answers) = &joined {
                                return answers[first + _index].map(|pos| pos.symbol(inv));
                            }
                            self.types
                                .get(name)
                                .and_then(|bucket| choose(inv, bucket, s))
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
    }
}
