// Restores the code inside `${...}` of JavaScript template literals, which
// the string masker blanks with the literal: `${LIMIT}` reads LIMIT. String
// literals inside a substitution stay blank; nested templates recurse.
pub(super) fn template_expressions(text: &[u8], masked: &mut [u8]) {
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            b'/' if text.get(i + 1) == Some(&b'/') => {
                while i < text.len() && text[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if text.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < text.len() && &text[i..i + 2] != b"*/" {
                    i += 1;
                }
                i += 2;
            }
            b'\'' | b'"' => i = skip_string(text, i),
            b'`' => i = template(text, masked, i, 0),
            _ => i += 1,
        }
    }
}

// The index after the quoted string at `start`, which ends at its quote or
// the end of the line.
pub(super) fn skip_string(text: &[u8], start: usize) -> usize {
    let quote = text[start];
    let mut i = start + 1;
    while i < text.len() && text[i] != quote && text[i] != b'\n' {
        i += if text[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

// Restores the substitutions of the template at `start` and returns the
// index after it.
pub(super) fn template(text: &[u8], masked: &mut [u8], start: usize, depth: usize) -> usize {
    let mut i = start + 1;
    while i < text.len() {
        #[cfg(test)]
        super::TEMPLATE_STEPS.with(|s| s.set(s.get() + 1));
        match text[i] {
            b'\\' => i += 2,
            b'`' => return i + 1,
            b'$' if text.get(i + 1) == Some(&b'{') => {
                i += 2;
                let mut braces = 1usize;
                while i < text.len() && braces > 0 {
                    match text[i] {
                        // Comments in a substitution stay blank.
                        b'/' if text.get(i + 1) == Some(&b'/') => {
                            while i < text.len() && text[i] != b'\n' {
                                i += 1;
                            }
                            continue;
                        }
                        b'/' if text.get(i + 1) == Some(&b'*') => {
                            i += 2;
                            while i + 1 < text.len() && &text[i..i + 2] != b"*/" {
                                i += 1;
                            }
                            i += 2;
                            continue;
                        }
                        b'{' => braces += 1,
                        b'}' => braces -= 1,
                        b'\'' | b'"' => {
                            i = skip_string(text, i);
                            continue;
                        }
                        b'`' => {
                            // Templates nest without bound in source; past
                            // the cap the inner one's text reads as code.
                            if depth >= 64 {
                                i += 1;
                                continue;
                            }
                            i = template(text, masked, i, depth + 1);
                            continue;
                        }
                        _ => {}
                    }
                    if braces > 0 {
                        masked[i] = text[i];
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    i
}

// Blanks the bodies of JavaScript regular expression literals, which the
// string masker leaves: `/ERROR/.test(s)` reads no binding named ERROR. A
// slash opens a literal where an operand is expected: after an operator,
// an opening bracket, a comma, a line start or a keyword such as return.
pub(super) fn mask_regexps(masked: String) -> String {
    let mut bytes = masked.into_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'/' || bytes.get(i + 1).is_some_and(|b| matches!(b, b'/' | b'*')) {
            i += 1;
            continue;
        }
        // The previous non-blank byte, found without rereading the prefix.
        let mut k = i;
        while k > 0 && matches!(bytes[k - 1], b' ' | b'\t' | b'\r') {
            k -= 1;
        }
        let word_start = bytes[..k]
            .iter()
            .rposition(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')))
            .map_or(0, |p| p + 1);
        // `</a>` closes a JSX tag and `/>` ends one, and after a postfix
        // `n++` a slash divides: none of them opens a literal.
        let postfix = k > 1 && matches!(&bytes[k - 2..k], b"++" | b"--");
        if bytes.get(i + 1) == Some(&b'>') || k > 0 && bytes[k - 1] == b'<' || postfix {
            i += 1;
            continue;
        }
        let operand = k == 0
            || b"(,=:[!&|?{};+-*%>~^\n".contains(&bytes[k - 1])
            || matches!(
                &bytes[word_start..k],
                b"return" | b"typeof" | b"case" | b"in" | b"of" | b"yield" | b"await" | b"void"
            );
        if !operand {
            i += 1;
            continue;
        }
        // Scan to the closing slash on the same line, outside a class.
        let mut j = i + 1;
        let mut class = false;
        let mut end = None;
        while j < bytes.len() && bytes[j] != b'\n' {
            match bytes[j] {
                b'\\' => j += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => {
                    end = Some(j);
                    break;
                }
                _ => {}
            }
            j += 1;
        }
        let Some(end) = end else {
            i += 1;
            continue;
        };
        for b in &mut bytes[i + 1..end] {
            if !matches!(*b, b'\r' | b'\n') {
                *b = b' ';
            }
        }
        i = end + 1;
    }
    String::from_utf8(bytes).unwrap_or_default()
}
