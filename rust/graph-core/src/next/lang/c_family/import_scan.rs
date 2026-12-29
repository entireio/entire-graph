pub(super) fn include() -> &'static regex::Regex {
    re!(r#"^\s*#\s*include\s+[<"]([^>"]+)[>"]"#)
}
