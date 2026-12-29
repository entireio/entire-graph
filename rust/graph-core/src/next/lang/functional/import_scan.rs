pub(super) fn ocaml() -> &'static regex::Regex {
    re!(r"^\s*open\s+([A-Za-z0-9_.]+)")
}
