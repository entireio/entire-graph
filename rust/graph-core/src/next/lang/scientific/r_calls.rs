// In R a dot is part of the identifier. The ordinary call scanner stops
// at dots to avoid treating object methods as free functions. This input
// already has comment and string ranges excluded by the syntax pass.
pub(super) fn dotted<'a>(block: &'a str, mut record: impl FnMut(&'a str, usize)) {
    if !crate::next::use_family("R") || !block.contains('.') {
        return;
    }
    for site in re!(r"[\w.]+\s*\(").find_iter(block) {
        let name = site.as_str().trim_end_matches('(').trim_end();
        if !name.contains('.')
            || name.starts_with(|c: char| c.is_ascii_digit() || c == '_')
            || name
                .strip_prefix('.')
                .is_some_and(|tail| tail.starts_with(|c: char| c.is_ascii_digit()))
        {
            continue;
        }
        if block[..site.start()]
            .trim_end()
            .ends_with(['$', '@', ':', '`'])
        {
            continue;
        }
        record(name, site.start());
    }
}

#[test]
fn dotted_r_calls_exclude_namespace_and_member_access() {
    let mut names = Vec::new();
    dotted(
        "sort.int(.local(x), pkg::sort.raw(x), obj $ get.key(x), a@slot.x())",
        |name, at| names.push((name, at)),
    );
    assert_eq!(names, [("sort.int", 0), (".local", 9)]);
}

#[cfg(test)]
#[path = "phase1.rs"]
mod phase1;
