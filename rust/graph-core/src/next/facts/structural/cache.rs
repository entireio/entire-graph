//! Only the container overrides have to survive. Structural rows, evidence,
//! and the lexical parent of every unmodified member come from the current file.
use super::{Position, Store};
use crate::model::{File, Inventory, SharedText, Symbol};
use crate::next::{facts::TypeName, intern::Name};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

type Stamp = [u8; 32];

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Bindings(Option<Box<Answers>>);

#[derive(Debug, Serialize, Deserialize)]
struct Answers {
    inputs: Stamp,
    changes: Vec<Change>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Change {
    // Local occurrence in the validated declaration stream, never an
    // inventory ordinal or an interned name from another request.
    pub ordinal: u32,
    #[serde(serialize_with = "text")]
    pub target: SharedText,
    pub module: bool,
}

fn text<S: serde::Serializer>(value: &SharedText, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(value.as_str())
}

impl Bindings {
    pub(super) fn lookup(&self, inputs: &Stamp) -> Option<&[Change]> {
        self.0
            .as_ref()
            .filter(|saved| &saved.inputs == inputs)
            .map(|saved| saved.changes.as_slice())
    }

    pub(super) fn save(
        &mut self,
        state: &crate::incremental::Resolution,
        inputs: Stamp,
        changes: &[Change],
    ) {
        let extra = changes
            .iter()
            .map(|c| size_of::<Change>() + c.target.len())
            .sum::<usize>();
        self.0 = state.reserve(size_of::<Answers>() + extra).then(|| {
            Box::new(Answers {
                inputs,
                changes: changes.to_vec(),
            })
        });
    }
}

fn field(h: &mut Sha256, value: &str) {
    h.update((value.len() as u64).to_le_bytes());
    h.update(value.as_bytes());
}

fn candidate(h: &mut Sha256, s: &Symbol) {
    field(h, &s.id);
    field(h, &s.file_path);
    h.update(s.start_line.to_le_bytes());
}

// Index candidate stamps once per question across the request. Interned
// names serve only as temporary keys, never as persisted evidence.
#[derive(Default)]
pub(super) struct Dependencies {
    owners: HashMap<TypeName<Name>, Stamp>,
    partials: HashMap<[Name; 3], Stamp>,
}

impl Dependencies {
    pub(super) fn new(store: &Store, inv: &Inventory) -> Self {
        let mut groups = HashMap::new();
        for (pos, key) in &store.partials {
            candidate(
                groups.entry(*key).or_insert_with(Sha256::new),
                pos.symbol(inv),
            );
        }
        let partials = groups
            .into_iter()
            .map(|(key, mut hash)| {
                // Reordering equal-priority declarations can break a tie.
                candidate(&mut hash, store.anchors[&key].symbol(inv));
                (key, hash.finalize().into())
            })
            .collect();
        Self {
            partials,
            ..Self::default()
        }
    }

    pub(super) fn stamp(
        &mut self,
        inv: &Inventory,
        store: &Store,
        file: &File,
        owners: &[(Position, TypeName<Name>)],
        partials: &HashMap<&str, [Name; 3]>,
    ) -> Option<Stamp> {
        if owners.is_empty() && partials.is_empty() {
            return None;
        }
        let mut hash = Sha256::new();
        field(&mut hash, &file.path);
        for &(pos, name) in owners {
            let member = pos.symbol(inv);
            hash.update([u8::from(matches!(name, TypeName::Folded(_)))]);
            hash.update(pos.symbol.to_le_bytes());
            candidate(&mut hash, member);
            field(&mut hash, &member.qualified_name);
            let stamp = self.owners.entry(name).or_insert_with(|| {
                let mut bucket = Sha256::new();
                for p in store.types.get(&name).into_iter().flatten() {
                    candidate(&mut bucket, p.symbol(inv));
                }
                // A missing name has an empty bucket. Adding a candidate
                // must invalidate even a previously empty answer.
                bucket.finalize().into()
            });
            hash.update(*stamp);
        }
        hash.update([2]);
        let mut relevant = !owners.is_empty();
        if !partials.is_empty() {
            for (ordinal, member) in file.symbols.iter().enumerate() {
                if member.container_id.is_empty() {
                    continue;
                }
                // A former miss becoming a hit enters this ordered stream.
                if let Some(key) = partials.get(member.container_id.as_str()) {
                    relevant = true;
                    hash.update(ordinal.to_le_bytes());
                    candidate(&mut hash, member);
                    field(&mut hash, &member.container_id);
                    hash.update(self.partials[key]);
                }
            }
        }
        relevant.then(|| hash.finalize().into())
    }
}
