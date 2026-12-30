//! Julia resolves module methods separately from unqualified file symbols.
use super::*;

pub(super) fn mask(block: &str) -> String {
    let masked = resolver::masked(block);
    re!(r"(?s)#=.*?(?:=#|$)|#[^\n]*")
        .replace_all(&masked, |m: &regex::Captures| " ".repeat(m[0].len()))
        .into_owned()
}

pub(super) struct Scope<'a> {
    caller: &'a Symbol,
    bound: HashSet<&'a str>,
    nested: bool,
}

impl<'a> Scope<'a> {
    pub(super) fn new(
        from: Option<&'a Symbol>,
        block: &'a str,
        masked: &str,
        symbols: &[Symbol],
    ) -> Option<Self> {
        let caller =
            from.filter(|s| s.kind == "method" && !s.local && !s.container_id.is_empty())?;
        let bound = crate::syntax::julia_scopes::bindings(block, masked)?;
        let nested = symbols.iter().any(|s| {
            s.local
                && matches!(s.kind.as_str(), "function" | "method")
                && s.id != caller.id
                && caller.start_line <= s.start_line
                && s.end_line <= caller.end_line
        });
        Some(Self {
            caller,
            bound,
            nested,
        })
    }

    /// The generic resolver retains a same-container type for constructors.
    /// Ambiguous overloads and reachable local methods suppress the fallback.
    pub(super) fn resolution<'b>(&self, name: &str, candidates: &[&'b Symbol]) -> Resolution<'b> {
        if self.bound.contains(name) {
            return Resolution::Generic;
        }
        let mut methods = candidates.iter().copied().filter(|s| {
            s.kind == "method"
                && s.container_id == self.caller.container_id
                && s.id != self.caller.id
                && (!s.local
                    || self.caller.start_line <= s.start_line && s.end_line <= self.caller.end_line)
        });
        let Some(first) = methods.next() else {
            return Resolution::Generic;
        };
        let second = methods.next();
        if first.local || second.is_some_and(|s| s.local) || methods.any(|s| s.local) {
            return Resolution::Blocked;
        }
        if self.nested
            || candidates
                .iter()
                .any(|s| is_type(s) && s.container_id == self.caller.container_id)
        {
            return Resolution::Generic;
        }
        if second.is_some() {
            Resolution::Blocked
        } else {
            Resolution::Method(first)
        }
    }
}

pub(super) enum Resolution<'a> {
    Generic,
    Blocked,
    Method(&'a Symbol),
}

// The file-level pass blanks declarations. Intersect the original syntax
// positions with the same masked block the resolver actually scanned.
pub(super) fn record(
    file: &File,
    output: &scip::Sites,
    targets: &[Relation],
    name: &str,
    base: usize,
    block: &str,
) {
    let Some(edge) = targets.iter().find(|r| r.kind == "CALLS") else {
        return;
    };
    let Some(facts) = file.call_exclusions.validation() else {
        return;
    };
    let offsets = facts.specialists.offsets(name, base..base + block.len());
    let offsets = offsets.iter().copied().filter(|&i| {
        let start = i - base;
        block.get(start..start + name.len()) == Some(name)
    });
    // The native resolver picks the nearest same-file overload as a
    // name-only hint. Unlike a globally unique workspace match, that
    // single edge cannot identify which overload each call uses.
    if targets.len() > 1 || (edge.relation_scope == "file" && edge.resolution == "name_only") {
        output.omit(edge, offsets.count());
    } else {
        output.record_offsets(edge, name, 0, offsets);
    }
}

// The generic name fallback chose a specific symbol. Disproving that
// target does not establish which of the other overloads Julia would call.
pub(super) fn filter(
    file: &File,
    caller: &Symbol,
    local: Option<&Vec<&Symbol>>,
    targets: &mut Vec<Relation>,
) {
    use crate::syntax::call_sites::Exclusions;
    let skip = match &file.call_exclusions {
        Exclusions::JuliaDisjoint(pairs) => pairs.as_ref(),
        Exclusions::Measured(f) => &f.julia_disjoint,
        _ => return,
    };
    let Some(local) = local else { return };
    targets.retain(|r| {
        r.kind != "CALLS"
            || !local.iter().any(|to| {
                to.id == r.to_id
                    && skip
                        .binary_search(&(caller.source_start_byte, to.source_start_byte))
                        .is_ok()
            })
    });
}
