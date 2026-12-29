pub(super) fn require() -> &'static regex::Regex {
    re!(r#"^\s*require(?:_relative)?\s+['"]([^'"]+)['"]"#)
}
