pub(super) fn include() -> &'static crate::next::pattern::Regex {
    re!(r#"^\s*#\s*include\s+[<"]([^>"]+)[>"]"#)
}
