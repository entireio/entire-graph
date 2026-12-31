pub(super) fn lua() -> &'static crate::next::pattern::Regex {
    re!(r#"require\s*(?:\(|\s)\s*["']([^"']+)["']"#)
}
