pub(super) fn require() -> &'static crate::next::pattern::Regex {
    re!(r#"^\s*require(?:_relative)?\s+['"]([^'"]+)['"]"#)
}
