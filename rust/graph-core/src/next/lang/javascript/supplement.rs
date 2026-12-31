use super::*;

// Declaration recovery and import resolution must agree on the synthetic
// name, including the first-dot rule for files such as loader.worker.ts.
pub(crate) fn anonymous_default<'p, 's>(
    path: &'p str,
    masked: &'s [u8],
) -> Option<(&'p str, regex::bytes::Captures<'s>)> {
    let captures = DEFAULT.captures(masked)?;
    let base = path.rsplit('/').next()?;
    let name = base
        .split_once('.')
        .filter(|(head, _)| !head.is_empty())
        .map_or(base, |(head, _)| head);
    (!name.is_empty()).then_some((name, captures))
}

// Yield one top-level property at a time, including its original
// byte range for resolver evidence. Nested resolver maps and arguments
// can themselves contain commas and quoted braces.
pub(super) fn object_properties(
    src: &[u8],
    mut start: usize,
    end: usize,
) -> impl Iterator<Item = (usize, &[u8])> {
    let mut i = start;
    std::iter::from_fn(move || {
        let mut depth = 0u32;
        let mut quote = 0;
        while i <= end {
            let c = src[i];
            i += 1;
            if quote != 0 {
                if c == quote {
                    quote = 0
                } else if c == b'\\' {
                    i += 1
                }
                continue;
            }
            if matches!(c, 34 | 39 | 96) {
                quote = c;
                continue;
            }
            if matches!(c, b'{' | b'(' | b'[') {
                depth += 1;
                continue;
            }
            if matches!(c, b'}' | b')' | b']') && i <= end {
                depth = depth.saturating_sub(1);
                continue;
            }
            if i <= end && (depth != 0 || c != b',') {
                continue;
            }
            let raw = &src[start..i - 1];
            let offset = start;
            start = i;
            return Some((offset, raw));
        }
        None
    })
}
