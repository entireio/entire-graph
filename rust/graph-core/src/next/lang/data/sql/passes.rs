//! What a dialect adds to the linker. A pass sees the whole repository, so it
//! can relate files that the readers only see one at a time: a package body to
//! its specification, or a template to the model it names.
use crate::model::{File, Inventory, Relation};

/// What one dialect contributes. Every field of `NONE` does nothing.
#[derive(Clone, Copy)]
pub(crate) struct Passes {
    /// Declare what only the repository as a whole shows, once every file is
    /// read and before anything is linked. Cached files come through here too,
    /// so take back what an earlier state of the repository added.
    pub declare: Option<fn(&mut Inventory)>,
    /// Build the pass for one repository. Runs in both profiles. `inv.full`
    /// tells them apart.
    pub start: Option<Start>,
    /// What the pass reads from `f`, of any language, other than the path, the
    /// language and the symbols. Resolutions are cached until this changes.
    pub stamp: Option<fn(&File) -> Option<Vec<u8>>>,
}

pub(crate) type Start = for<'a> fn(&'a Inventory) -> Box<dyn Pass + 'a>;

pub(crate) trait Pass {
    /// Emit the relations whose evidence is in `f`, a SQL file. Runs after its
    /// table uses. The fast profile drops USES_TYPE and DATA_FLOWS, which it
    /// has for no file.
    fn resolve(&self, _f: &File, _emit: &mut dyn FnMut(Relation)) {}

    /// The id of the candidate that a call means, out of two or more that share
    /// the written name. None leaves the choice to the next pass and then to
    /// the binder.
    fn target<'c>(&self, _candidates: &[&'c str]) -> Option<&'c str> {
        None
    }
}

impl Passes {
    pub const NONE: Self = Self {
        declare: None,
        start: None,
        stamp: None,
    };
}

/// The one place to register a pass.
const PASSES: &[Passes] = &[
    Passes {
        start: Some(super::oracle::start_ties),
        stamp: Some(super::oracle::tie_stamp),
        ..Passes::NONE
    },
    Passes {
        declare: Some(super::templated::declare_models),
        start: Some(super::templated::start_models),
        stamp: Some(super::templated::project_stamp),
    },
];

#[cfg(test)]
thread_local!(static HOOKS: std::cell::Cell<Option<Passes>> = const { std::cell::Cell::new(None) });

fn all() -> impl Iterator<Item = Passes> {
    let passes = if crate::next::use_family("SQL") {
        PASSES
    } else {
        &[]
    };
    let passes = passes.iter().copied();
    #[cfg(test)]
    let passes = passes.chain(HOOKS.get());
    passes
}

pub(crate) fn declare(inv: &mut Inventory) {
    all()
        .filter_map(|p| p.declare)
        .for_each(|declare| declare(inv));
}

pub(crate) fn start<'a>(inv: &'a Inventory) -> Vec<Box<dyn Pass + 'a>> {
    all()
        .filter_map(|p| p.start)
        .map(|start| start(inv))
        .collect()
}

pub(crate) fn stamps(f: &File) -> impl Iterator<Item = Vec<u8>> + '_ {
    all().filter_map(|p| p.stamp?(f))
}

#[cfg(test)]
#[path = "passes_tests.rs"]
mod tests;
