pub(super) fn source() -> &'static regex::Regex {
    re!(r#"^\s*(?:source|\.)\s+["']?([^"'\s]+)"#)
}
