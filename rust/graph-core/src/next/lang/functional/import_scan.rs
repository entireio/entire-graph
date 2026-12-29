pub(super) fn ocaml() -> &'static crate::next::pattern::Regex {
    re!(r"^\s*open\s+([A-Za-z0-9_.]+)")
}
