pub(super) fn source() -> &'static crate::next::pattern::Regex {
    re!(r#"^\s*(?:source|\.)\s+["']?([^"'\s]+)"#)
}
