// Names of the `macro_rules!` macros in a Rust file whose definition (the
// text up to the next `macro_rules!`) uses `stringify!`.
pub(super) fn stringifying_macro_rules(src: &[u8]) -> Vec<Vec<u8>> {
    const MARK: &[u8] = b"macro_rules!";
    let starts: Vec<usize> = src
        .windows(MARK.len())
        .enumerate()
        .filter(|(_, w)| *w == MARK)
        .map(|(i, _)| i)
        .collect();
    let mut out = Vec::new();
    for (k, &start) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(src.len());
        let rest = src[start + MARK.len()..end].trim_ascii_start();
        let len = rest
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        if len > 0 && rest.windows(10).any(|w| w == b"stringify!") {
            out.push(rest[..len].to_vec());
        }
    }
    out
}
