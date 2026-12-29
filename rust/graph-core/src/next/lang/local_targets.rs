//! Candidate declarations are selected by the family while it still has a
//! live tree. Resolve only unique names among those exact declaration nodes.
//! Families must exclude shadowing and prove that a reference is a call.
use super::super::Node;
use crate::model::Entity;
use std::collections::{HashMap, HashSet};

pub(super) struct Targets<'a> {
    functions: HashMap<&'a [u8], Option<usize>>,
    recorded: HashSet<(usize, usize)>,
}

impl<'a> Targets<'a> {
    pub(super) fn new(
        entities: impl IntoIterator<Item = &'a Entity>,
        declarations: &[Node],
    ) -> Self {
        let eligible: HashSet<_> = declarations.iter().map(|n| n.start()).collect();
        let mut functions = HashMap::new();
        for entity in entities.into_iter().filter(|e| e.kind == "function") {
            let at = entity.source_start_byte;
            let target = (!entity.local && eligible.contains(&at)).then_some(at);
            functions
                .entry(entity.name.as_bytes())
                .and_modify(|slot| *slot = None)
                .or_insert(target);
        }
        Self {
            functions,
            recorded: HashSet::new(),
        }
    }

    pub(super) fn get(&self, name: &[u8]) -> Option<usize> {
        self.functions.get(name).copied().flatten()
    }

    pub(super) fn record(
        &mut self,
        calls: &mut Vec<(usize, usize, usize)>,
        owner: Node,
        target: usize,
        site: Node,
    ) {
        if owner.start() != target && self.recorded.insert((owner.start(), target)) {
            calls.push((owner.start(), target, site.start_line()));
        }
    }
}
