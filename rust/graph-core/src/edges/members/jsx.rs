//! JSX text children are prose, so `<p>LIMIT</p>` reads nothing, while the
//! expressions in braces, `<p>{LIMIT}</p>`, are code. The input is already
//! masked: strings, comments and regular expression bodies are blank.

/// Blanks the text children of every JSX element in `b`. An element whose
/// end is not found is left alone, so code is never blanked on a guess. An
/// element that runs to the end of the input stops the whole pass, since
/// every later start would run to the end as well, and a start that failed
/// is never parsed again, so each `<` is parsed at most once per enclosing
/// success.
pub(super) fn mask_text(b: &mut [u8]) {
    // Every start that failed once fails again, so it is parsed once.
    let mut failed = std::collections::HashSet::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'<' && opens_element(b, i) {
            let mut blanks = Vec::new();
            let mut ended = false;
            let parsed = element(b, i, &mut blanks, 0, &mut ended, &mut failed);
            if ended {
                return;
            }
            if let Some(end) = parsed {
                for (start, end) in blanks {
                    for byte in &mut b[start..end] {
                        if !matches!(*byte, b'\n' | b'\r') {
                            *byte = b' ';
                        }
                    }
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

// Whether the `<` at `i` starts an element: a tag name or a fragment where
// an operand is expected, not a comparison or a type argument.
fn opens_element(b: &[u8], i: usize) -> bool {
    if !b
        .get(i + 1)
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'>')
    {
        return false;
    }
    let mut k = i;
    while k > 0 && b[k - 1].is_ascii_whitespace() {
        k -= 1;
    }
    if k == 0 || b"(,=:?&|{};[!>".contains(&b[k - 1]) {
        return true;
    }
    let start = b[..k]
        .iter()
        .rposition(|c| !(c.is_ascii_alphanumeric() || *c == b'_'))
        .map_or(0, |p| p + 1);
    matches!(&b[start..k], b"return" | b"yield" | b"default" | b"await")
}

// The index after the element at `i`, recording its text children in
// `blanks`; None when it does not close.
fn element(
    b: &[u8],
    i: usize,
    blanks: &mut Vec<(usize, usize)>,
    depth: usize,
    ended: &mut bool,
    failed: &mut std::collections::HashSet<usize>,
) -> Option<usize> {
    if depth > 64 || failed.contains(&i) {
        return None;
    }
    let parsed = parse(b, i, blanks, depth, ended, failed);
    if parsed.is_none() {
        failed.insert(i);
    }
    parsed
}

#[cfg(test)]
thread_local! {
    static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn parse(
    b: &[u8],
    i: usize,
    blanks: &mut Vec<(usize, usize)>,
    depth: usize,
    ended: &mut bool,
    failed: &mut std::collections::HashSet<usize>,
) -> Option<usize> {
    #[cfg(test)]
    PARSES.with(|p| p.set(p.get() + 1));
    let mut j = i + 1;
    if b.get(j) == Some(&b'>') {
        j += 1;
    } else {
        let name = j;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b"_.:-".contains(&b[j])) {
            j += 1;
        }
        // `<T,>` and `<T extends X>` are TypeScript type parameters.
        if !b
            .get(j)
            .is_some_and(|c| c.is_ascii_whitespace() || b">/{".contains(c))
            || b[j..].starts_with(b" extends ")
            || j == name
        {
            return None;
        }
        loop {
            let Some(&c) = b.get(j) else {
                *ended = true;
                return None;
            };
            match c {
                b'{' => j = code(b, j + 1, blanks, depth, ended, failed)?,
                b'/' if b.get(j + 1) == Some(&b'>') => return Some(j + 2),
                b'>' => {
                    j += 1;
                    break;
                }
                b'<' => return None,
                _ => j += 1,
            }
        }
    }
    let mut text = j;
    loop {
        let Some(&c) = b.get(j) else {
            *ended = true;
            return None;
        };
        match c {
            b'<' if b.get(j + 1) == Some(&b'/') => {
                blanks.push((text, j));
                let Some(close) = b[j..].iter().position(|c| *c == b'>') else {
                    *ended = true;
                    return None;
                };
                return Some(j + close + 1);
            }
            b'<' => {
                blanks.push((text, j));
                j = element(b, j, blanks, depth + 1, ended, failed)?;
                text = j;
            }
            b'{' => {
                blanks.push((text, j));
                j = code(b, j + 1, blanks, depth, ended, failed)?;
                text = j;
            }
            _ => j += 1,
        }
    }
}

// The index after the `}` closing the expression that starts at `i`,
// recording the text of elements nested in it.
fn code(
    b: &[u8],
    i: usize,
    blanks: &mut Vec<(usize, usize)>,
    depth: usize,
    ended: &mut bool,
    failed: &mut std::collections::HashSet<usize>,
) -> Option<usize> {
    let mut open = 1usize;
    let mut j = i;
    while j < b.len() {
        match b[j] {
            b'{' => open += 1,
            b'}' => {
                open -= 1;
                if open == 0 {
                    return Some(j + 1);
                }
            }
            // A nested element that fails fails the expression, and so the
            // element around it: resuming one byte later would walk the
            // rest of the input again at every level.
            b'<' if opens_element(b, j) => {
                j = element(b, j, blanks, depth + 1, ended, failed)?;
                continue;
            }
            _ => {}
        }
        j += 1;
    }
    *ended = true;
    None
}

#[cfg(test)]
mod tests {
    use super::PARSES;

    // Each element start is parsed a bounded number of times, however its
    // nested elements fail.
    fn parses(text: &str) -> usize {
        PARSES.with(|p| p.set(0));
        super::mask_text(&mut text.as_bytes().to_vec());
        PARSES.with(|p| p.get())
    }

    #[test]
    fn failed_nested_elements_are_parsed_a_bounded_number_of_times() {
        for n in [100, 400] {
            let starts = 2 * n + 2;
            let mut doubling = String::from("=");
            doubling.push_str(&"<a>{".repeat(n));
            doubling.push_str(&"}".repeat(n));
            doubling.push_str("<b <");
            let mut walking = String::from("=<a>{(");
            walking.push_str(&"<b x={".repeat(n));
            walking.push_str(&"}>}".repeat(n));
            walking.push_str("<c <");
            for text in [doubling, walking] {
                assert!(
                    parses(&text) <= 2 * starts,
                    "{} parses for {starts} starts",
                    parses(&text)
                );
            }
        }
    }
}
