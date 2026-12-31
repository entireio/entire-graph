use super::*;

// Keep PHP namespace paths intact until lookup in the declaring scope.
// Scanning a dotted-name pattern first would also bind a partial prefix.
pub(super) fn constructor() -> &'static crate::next::pattern::Regex {
    re!(r"\$([A-Za-z_]\w*)\s*=\s*(?i:new)\s+(\\?(?:[A-Za-z_]\w*\\)*[A-Za-z_]\w*)\s*[(;]")
}

pub(super) fn factory_results(index: &Index<'_>, from: &Symbol, block: &str, methods: &mut Types) {
    if let Some(returns) = index.returns.get(from.file_path.as_str()) {
        for c in
            re!(r"\$([A-Za-z_]\w*)\s*=\s*\$this\s*->\s*([A-Za-z_]\w*)\s*\(").captures_iter(block)
        {
            if let Some(t) = returns.get(&c[2]).and_then(|v| v.first()) {
                methods
                    .entry(c[1].into())
                    .or_insert((t.clone(), Source::Factory));
            }
        }
    }
}
