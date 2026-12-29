pub(super) fn elixir() -> &'static regex::Regex {
    re!(r"^\s*(?:alias|import|require|use)\s+([A-Za-z0-9_.]+)")
}
