//! Common Lisp package qualification and source recognition.
use super::*;
pub(super) fn unclassified(data: &[u8], size: usize) -> bool {
    // An OpenCL kernel also has parentheses, but its first source
    // line is a C declaration, directive or comment.
    let source = String::from_utf8_lossy(data);
    let first = source
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with(';'));
    first.map_or(data.len() == size, |line| {
        !(line.starts_with('(')
            || line.starts_with("#|")
            || line.starts_with("#+")
            || line.starts_with("#-"))
    })
}
pub(super) fn split(r: &Reference) -> (&str, &str) {
    r.name
        .split_once(':')
        .map_or(("", r.name.as_str()), |(pkg, name)| {
            (pkg, name.trim_start_matches(':'))
        })
}
pub(super) fn package_call(owner: &str, caller: &str, to: &Symbol) -> bool {
    !owner.is_empty()
        || caller.to_lowercase()
            == to
                .qualified_name
                .rsplit_once('.')
                .map_or("", |p| p.0)
                .to_lowercase()
}
