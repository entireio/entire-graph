//! Join the specialist resolvers' qualified spellings to application heads
//! in the current owner. Never infer a position from the evidence span.
use super::*;
use std::ops::Range;

pub(super) fn scan(
    file: &File,
    range: Range<usize>,
    output: Option<&scip::Sites>,
    emit: &mut dyn FnMut(Relation),
    resolve: impl FnOnce(&mut dyn FnMut(Relation)),
) {
    let Some((output, facts)) = output.zip(file.call_exclusions.validation()) else {
        resolve(emit);
        return;
    };
    // These resolvers emit one candidate per (spelling, target) with the
    // exact qualified spelling in call_site. Arity siblings in Erlang and
    // competing imported modules can give one spelling multiple targets.
    // Retain their native edges but withhold ambiguous sites.
    let mut edges = Vec::new();
    resolve(&mut |edge| edges.push(edge));
    let mut selected = HashMap::<_, (&Relation, bool)>::new();
    for edge in &edges {
        if let Some(site) = edge
            .evidence
            .iter()
            .find(|e| matches!(e.kind.as_str(), "call_site" | "top_level_call_site"))
        {
            selected
                .entry(site.detail.as_str())
                .and_modify(|(first, ambiguous)| *ambiguous |= first.to_id != edge.to_id)
                .or_insert((edge, false));
        }
    }
    for (spelling, (edge, ambiguous)) in selected {
        let name = spelling.rsplit([':', '.']).next().unwrap_or_default();
        let offsets = facts.specialists.offsets(spelling, range.clone());
        if ambiguous {
            // Charge each rejected application head once, regardless of
            // how many competing targets the resolver emitted.
            output.omit(edge, offsets.len());
        } else {
            output.record_offsets(edge, name, 0, offsets.iter().copied());
        }
    }
    for edge in edges {
        emit(edge);
    }
}
