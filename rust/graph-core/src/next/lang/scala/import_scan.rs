pub(super) fn scala() -> &'static regex::Regex {
    re!(r"^\s*import\s+(?:static\s+)?([A-Za-z0-9_.*]+)")
}
