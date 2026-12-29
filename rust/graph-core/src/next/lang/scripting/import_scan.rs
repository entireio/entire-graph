pub(super) fn lua() -> &'static regex::Regex {
    re!(r#"require\s*(?:\(|\s)\s*["']([^"']+)["']"#)
}
