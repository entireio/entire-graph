pub(super) fn elixir() -> &'static crate::next::pattern::Regex {
    re!(r"^\s*(?:alias|import|require|use)\s+([A-Za-z0-9_.]+)")
}
