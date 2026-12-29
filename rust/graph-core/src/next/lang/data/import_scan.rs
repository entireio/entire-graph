pub(super) fn cue() -> &'static crate::next::pattern::Regex {
    re!(r#"^\s*import\s+(?:\(\s*)?"([^"]+)""#)
}
