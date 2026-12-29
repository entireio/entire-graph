// Keep the full package or enclosing type in a Java enum access.
// A receiver such as get().Role is not a qualified type name.
pub(super) fn java_qualifier(text: &str) -> Option<&str> {
    let mut prefix = text;
    loop {
        let start = prefix
            .trim_end_matches(|c: char| c == '$' || unicode_ident::is_xid_continue(c))
            .len();
        if start == prefix.len() {
            return None;
        }
        let Some(rest) = text[..start].trim_end().strip_suffix('.') else {
            return Some(&text[start..]);
        };
        prefix = rest.trim_end();
    }
}
