pub(super) fn cue() -> &'static regex::Regex {
    re!(r#"^\s*import\s+(?:\(\s*)?"([^"]+)""#)
}
