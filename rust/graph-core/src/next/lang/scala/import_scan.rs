pub(super) fn scala() -> &'static crate::next::pattern::Regex {
    re!(r"^\s*import\s+(?:static\s+)?([A-Za-z0-9_.*]+)")
}
