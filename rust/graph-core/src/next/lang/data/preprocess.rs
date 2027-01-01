// PostgreSQL dollar quotes, `$tag$ ... $tag$`, found by a small lexer that
// steps over ordinary strings, quoted identifiers and comments, so `'$x$'`
// opens nothing. A tag follows identifier rules (no leading digit, no
// punctuation), so `$1,$2` is two parameters, and a `$` that continues a
// name (`a$b`) opens nothing. An opener without a closing tag is skipped.
pub(super) fn sql_dollar_quotes(src: &[u8]) -> Vec<std::ops::Range<usize>> {
    let tag_byte = |b: u8, first: bool| {
        b == b'_' || !b.is_ascii() || b.is_ascii_alphabetic() || !first && b.is_ascii_digit()
    };
    let skip_to = |from: usize, end: &[u8]| {
        src[from..]
            .windows(end.len())
            .position(|w| w == end)
            .map_or(src.len(), |p| from + p + end.len())
    };
    // Every tag-shaped `$tag$` by tag, in order, found in one pass, so each
    // opener finds its closer by binary search and the walk stays linear.
    let mut occurrences: std::collections::HashMap<&[u8], Vec<usize>> = Default::default();
    let mut k = 0;
    while k < src.len() {
        if src[k] == b'$' {
            let mut j = k + 1;
            while j < src.len() && tag_byte(src[j], j == k + 1) {
                j += 1;
            }
            if src.get(j) == Some(&b'$') {
                occurrences.entry(&src[k..=j]).or_default().push(k);
                k = j;
                continue;
            }
        }
        k += 1;
    }
    let mut bodies = Vec::new();
    let mut i = 0;
    while i < src.len() {
        match src[i] {
            quote @ (b'\'' | b'"') => {
                // A doubled quote stays inside the literal.
                let mut j = i + 1;
                while j < src.len() {
                    if src[j] == quote {
                        if src.get(j + 1) == Some(&quote) {
                            j += 2;
                            continue;
                        }
                        break;
                    }
                    j += 1;
                }
                i = j + 1;
            }
            b'-' if src.get(i + 1) == Some(&b'-') => i = skip_to(i, b"\n"),
            b'/' if src.get(i + 1) == Some(&b'*') => i = skip_to(i + 2, b"*/"),
            b'$' if !i
                .checked_sub(1)
                .is_some_and(|j| tag_byte(src[j], false) || src[j] == b'$') =>
            {
                let mut j = i + 1;
                while j < src.len() && tag_byte(src[j], j == i + 1) {
                    j += 1;
                }
                if src.get(j) != Some(&b'$') {
                    i += 1;
                    continue;
                }
                let tag = &src[i..=j];
                let after = occurrences.get(tag).and_then(|starts| {
                    let next = starts.partition_point(|&s| s <= j);
                    starts.get(next).copied()
                });
                match after {
                    Some(close) => {
                        let end = close + tag.len();
                        bodies.push(i..end);
                        i = end;
                    }
                    None => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    bodies
}
