//! Request-local names for projected facts. A file can be collected on
//! any worker. Only the ordered reducer assigns names shared across files.
//! Neither kind of id is serializable or a substitute for a symbol id.
use std::{borrow::Cow, collections::HashMap, num::TryFromIntError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Local(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Name(pub(super) u32);

#[derive(Default)]
pub(super) struct FileNames<'a> {
    ids: HashMap<Cow<'a, str>, Local>,
}

#[derive(Default)]
pub(super) struct Names<'a> {
    ids: HashMap<Cow<'a, str>, Name>,
}

pub(super) struct Remap(Vec<Name>);

impl Remap {
    pub(super) fn resolve(&self, local: Local) -> Name {
        self.0[local.0 as usize]
    }
}

impl<'a> FileNames<'a> {
    pub(super) fn intern(
        &mut self,
        text: impl Into<Cow<'a, str>>,
    ) -> Result<Local, TryFromIntError> {
        let next = self.ids.len();
        match self.ids.entry(text.into()) {
            std::collections::hash_map::Entry::Occupied(slot) => Ok(*slot.get()),
            std::collections::hash_map::Entry::Vacant(slot) => {
                Ok(*slot.insert(Local(u32::try_from(next)?)))
            }
        }
    }
}

impl<'a> Names<'a> {
    /// Use first occurrence, never the randomized hash iteration order.
    /// Names borrow the original text except when a language normalizes it.
    pub(super) fn merge(&mut self, file: FileNames<'a>) -> Result<Remap, TryFromIntError> {
        let mut ordered = vec![Cow::Borrowed(""); file.ids.len()];
        for (text, local) in file.ids {
            ordered[local.0 as usize] = text;
        }
        let mut map = Vec::with_capacity(ordered.len());
        for text in ordered {
            let next = self.ids.len();
            let id = match self.ids.entry(text) {
                std::collections::hash_map::Entry::Occupied(slot) => *slot.get(),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    *slot.insert(Name(u32::try_from(next)?))
                }
            };
            map.push(id);
        }
        Ok(Remap(map))
    }
}
