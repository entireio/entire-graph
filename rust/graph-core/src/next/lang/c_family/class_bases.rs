//! Qualified base lookup for declarations inside namespace wrappers.
use super::*;
use type_imports::Choice;

// The namespace mask retains source offsets but cannot always supply a
// public owner for a type. Only restore a short declaration when its own
// header establishes the missing namespace. A same-named project class
// cannot satisfy an arbitrary qualified base such as std::string.
fn wrapped(file: &File, target: &Symbol, owner: &str) -> bool {
    let Some(prefix) = file.content.get(..target.source_start_byte) else {
        return false;
    };
    let Ok(prefix) = std::str::from_utf8(prefix) else {
        return false;
    };
    let Some(marker) = re!(r"(?m)^[ \t]*([A-Z][A-Z0-9_]*_(?:BEGIN_NAMESPACE|NAMESPACE_BEGIN|END_NAMESPACE|NAMESPACE_END))[ \t]*\r?$")
        .captures_iter(prefix).last()
    else { return false };
    if !marker[1].contains("BEGIN") {
        return false;
    }
    let Some(boundary) = marker.get(0) else {
        return false;
    };
    let body = &prefix[boundary.end()..];
    if marker[1]
        .split('_')
        .next()
        .is_some_and(|id| id.eq_ignore_ascii_case(owner))
    {
        return true;
    }
    // A parser recovery can end a namespace block before the matching
    // closing brace. Keep the most recent explicit namespace boundary.
    body.lines()
        .rev()
        .find_map(|line| {
            let line = line.trim();
            if line.starts_with("namespace ") {
                return Some(
                    line.trim_start_matches("namespace ")
                        .trim_end_matches('{')
                        .trim()
                        == owner,
                );
            }
            (line.starts_with('}') && line.contains("// namespace")).then_some(false)
        })
        .unwrap_or(false)
}

pub(super) fn qualified<'a>(
    files: &type_imports::cpp::Files<'_>,
    spelling: &str,
    candidates: impl Iterator<Item = &'a Symbol> + Clone,
    choice: Choice<'a>,
) -> Choice<'a> {
    let Some((owner, rest)) = spelling.trim_start_matches("::").split_once("::") else {
        return choice;
    };
    let short = rest.replace("::", ".");
    let mut alternatives = candidates.clone().filter(|s| {
        s.qualified_name == short
            && files
                .get(&s.file_path)
                .is_some_and(|f| wrapped(f, s, owner))
    });
    let Some(target) = alternatives.next() else {
        return choice;
    };
    match choice {
        // A stale or separately vendored literal namespace is not a safe
        // substitute for a competing declaration behind a wrapper.
        Choice::Bound(named) if named.file_path != target.file_path => Choice::Blocked,
        Choice::Blocked if candidates.count() == 1 => Choice::Bound(target),
        _ => choice,
    }
}

// Keep the comparison adjustment on the qualified inheritance path.
// The previously accepted unqualified bases are outside this migration.
pub(super) fn incompatible_override(index: &Index<'_>, method: &Symbol, base: &Symbol) -> bool {
    crate::next::use_family("C++")
        && full_c::incompatible_override(method, base)
        && index
            .bases
            .get(method.file_path.as_str())
            .is_some_and(|bases| {
                bases.iter().any(|b| {
                    b.from.id == method.container_id
                        && b.from.signature.contains("::")
                        && b.to.is_some_and(|owner| owner.id == base.container_id)
                })
            })
}

#[cfg(test)]
#[path = "phase1.rs"]
mod phase1;
