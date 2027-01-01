//! A typed variable initialized with a parameterless inferred new() has
//! a known concrete type. Retain it just for the next statement at the same
//! margin. A write, branch, directive or different receiver loses the proof.
use super::*;

pub(super) fn dispatch(previous: &str, masked: &str, raw: &str) -> Option<String> {
    if !masked.contains("call") {
        return None;
    }
    let binding =
        re!(r"^([ \t]*)var((?:/[a-zA-Z_]\w*)+)/([a-zA-Z_]\w*)\s*=\s*new\s*\(\s*\)\s*;?\s*$")
            .captures(previous)?;
    let owner = &binding[2];
    if owner
        .split('/')
        .any(|part| matches!(part, "global" | "static" | "tmp" | "const" | "list"))
    {
        return None;
    }
    // Strings are masked byte for byte. Recover only a complete, plain
    // identifier from the argument slot, never an interpolated string.
    let site = re!(
        r#"^([ \t]*)(?:return\s+|[a-zA-Z_]\w*\s*\(\s*)?call\s*\(\s*(\w+)\s*,\s*"( +)"\s*\)\s*\("#
    )
    .captures(masked)?;
    if binding[1] != site[1] || binding[3] != site[2] {
        return None;
    }
    let method = raw.get(site.get(3)?.range())?;
    re!(r"^[a-zA-Z_]\w*$")
        .is_match(method)
        .then(|| format!("{owner}.{method}"))
}

#[test]
fn dreammaker_literal_method_requires_fresh_typed_receiver() {
    let mut scan = Scan::default();
    dreammaker(
        r#"/proc/run()
    var/datum/target = new()
    ASSERT(call(target, "work")() == 1)
    var/obj/tool/fresh = new()
    return call(fresh, "apply")(1)
/proc/skip()
    var/datum/a = new()
    call(b, "other")()
    var/datum/a = new()
    a = b
    call(a, "reassigned")()
    var/datum/a = new()
    call(a, "[dynamic]")()
    var/datum/a = new()
    call(a, "partial" + s)()
    var/datum/a = new()
    // call(a, "comment")()
"#,
        &mut scan,
    );
    let found: Vec<_> = scan
        .references
        .iter()
        .filter(|r| r.name.starts_with('/'))
        .map(|r| (r.name.as_str(), r.line))
        .collect();
    assert_eq!(found, [("/datum.work", 3), ("/obj/tool.apply", 5)]);
}
