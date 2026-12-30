use super::*;

pub(in super::super) fn csharp(src: &[u8]) -> Vec<u8> {
    pattern!(PRE, r"(?m)^[ \t]*#[^\n]*");
    pattern!(CAST, r"\*+\(\s*[A-Za-z_@][\w<>,.\s]*?\*+\s*\)");
    pattern!(ASYNC, r"[(,]\s*(async)\s*[,)]");
    pattern!(DICT, r"\{\s*\[[^\]\n]+\]\s*=\s*[^{}\n]+\}");
    let mut out = src.to_vec();
    if out.starts_with(&[0xef, 0xbb, 0xbf]) {
        out[..3].fill(b' ')
    }
    for cap in CAST.find_iter(src) {
        for c in &mut out[cap.range()] {
            if *c == b'*' {
                *c = b' '
            }
        }
    }
    for cap in ASYNC.captures_iter(src) {
        let Some(argument) = cap.get(1) else {
            continue;
        };
        out[argument.range()].copy_from_slice(b"arg__");
    }
    replace(&mut out, &DICT, b"{}");
    replace(&mut out, &PRE, b"");
    // The pinned grammar otherwise treats an extension block as a
    // constructor and its members as local declarations.
    pattern!(
        EXTENSION,
        r"(?:^|[{};])\s*(extension(?:\s*<[^;{}()]+>)?\s*\(\s*[\w@.<>?,\[\]]+(?:\s+\w+)*\s*\)\s*(?:where\s+[^;{}]+)?)\{"
    );
    if src.windows(9).any(|w| w == b"extension") {
        // A constructor of a type literally named extension has the
        // same spelling. Track the immediate containing declaration.
        pattern!(
            NAMED_EXTENSION,
            r"\b(?:class|struct|record)\s+@?extension\b[^;{}]*\{"
        );
        let code = crate::c::strip(src);
        let mut declarations = NAMED_EXTENSION
            .find_iter(&code)
            .map(|m| m.end() - 1)
            .peekable();
        let mut stack = Vec::new();
        let mut at = 0;
        for cap in EXTENSION.captures_iter(&code) {
            let Some(extension) = cap.get(1) else {
                continue;
            };
            while at < extension.start() {
                match code[at] {
                    b'{' => stack.push(declarations.next_if_eq(&at).is_some()),
                    b'}' => {
                        stack.pop();
                    }
                    _ => {}
                }
                at += 1;
            }
            if stack.last() == Some(&true) {
                continue;
            }
            let header = &mut out[extension.range()];
            blank(header);
            header[..7].copy_from_slice(b"class X");
        }
    }
    out
}

/// The F# grammar supports ordinary interpolation, but rejects verbatim,
/// multi-dollar and escaped-brace variants. Remove their sigils, leaving
/// verbatim escaping and all source spans intact.
pub(in super::super) fn fsharp(input: &[u8]) -> Vec<u8> {
    let mut out = fsharp_scan(input, false, 0);
    if input.windows(3).any(|w| w == b"#if") {
        // The grammar rejects directives splitting an attribute from its
        // declaration or a union from its representation visibility. These
        // optional decorations contain no declarations in either branch.
        // Keep conditions around executable code and declarations intact.
        pattern!(
            DECORATION,
            r"(?m)^[ \t]*#if[ \t]+[A-Za-z_][A-Za-z_0-9]*[ \t]*\r?\n[ \t]*(?:internal|private|public|\[<[A-Za-z_][A-Za-z_0-9.]*>\])[ \t]*\r?\n[ \t]*#endif[ \t]*\r?$"
        );
        let code = fsharp_scan(input, true, 0);
        for decoration in DECORATION.find_iter(input) {
            let span = decoration.range();
            if input[span.clone()] == code[span.clone()] {
                for b in &mut out[span] {
                    if !matches!(*b, b'\n' | b'\r') {
                        *b = b' ';
                    }
                }
            }
        }
    }
    out
}

// Both scans must agree on where a literal ends. During call resolution,
// leave an operand in place of each literal and retain byte and line offsets.
pub(crate) fn fsharp_calls(source: &str) -> String {
    String::from_utf8(fsharp_scan(source.as_bytes(), true, 32))
        .unwrap_or_else(|_| " ".repeat(source.len()))
}

// Go's unqualified parenthesized and juxtaposition scans skip the entire
// string. Only the pipeline and qualified scans look through interpolation.
pub(crate) fn fsharp_direct(source: &str) -> String {
    String::from_utf8(fsharp_scan(source.as_bytes(), true, 0))
        .unwrap_or_else(|_| " ".repeat(source.len()))
}

// Keep only the expressions of interpolated strings visible to call scanning.
// A format/alignment suffix starts at the top level, never in e.g. pair(x,y).
pub(super) fn interpolation_ranges(s: &[u8], dollars: usize) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'{' {
            i += 1;
            continue;
        }
        let open = i;
        while s.get(i) == Some(&b'{') {
            i += 1;
        }
        if ((i - open) / dollars) % 2 == 0 {
            continue;
        }
        let start = i;
        let mut end = None;
        let mut depth = 0usize;
        let mut comment = 0usize;
        while i < s.len() {
            if s[i..].starts_with(b"(*") {
                comment += 1;
                i += 2;
            } else if comment > 0 && s[i..].starts_with(b"*)") {
                comment -= 1;
                i += 2;
            } else if comment > 0 {
                i += 1;
            } else if s[i..].starts_with(b"//") {
                i += s[i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .unwrap_or(s.len() - i);
            } else if depth == 0 && s[i] == b'}' {
                let close = i;
                while s.get(i) == Some(&b'}') {
                    i += 1;
                }
                if i - close >= dollars {
                    ranges.push(start..end.unwrap_or(close));
                    break;
                }
            } else {
                match s[i] {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                    b':' | b',' if depth == 0 && end.is_none() => end = Some(i),
                    _ => {}
                }
                i += 1;
            }
        }
    }
    ranges
}

pub(super) fn fsharp_scan(input: &[u8], calls: bool, remaining: u8) -> Vec<u8> {
    let mut out = input.to_vec();
    let mut i = 0;
    while i < input.len() {
        let token = i;
        let mut literal = false;
        let mut interpolation = None;
        if input[i..].starts_with(b"//") {
            i += input[i..]
                .iter()
                .position(|b| *b == b'\n')
                .unwrap_or(input.len() - i);
            // The grammar expects content after an XML documentation prefix.
            // Treat an empty doc line as an ordinary comment in the parse view.
            if !calls && input[token..i].trim_ascii_end() == b"///" {
                out[token + 2] = b' ';
            }
        } else if input[i..].starts_with(b"(*") {
            let mut depth = 1;
            i += 2;
            while i < input.len() && depth > 0 {
                if input[i..].starts_with(b"(*") {
                    depth += 1;
                    i += 2
                } else if input[i..].starts_with(b"*)") {
                    depth -= 1;
                    i += 2
                } else {
                    i += 1
                }
            }
        } else if input[i..].starts_with(b"'\"'") {
            literal = true;
            i += 3
        } else if matches!(input[i], b'@' | b'$' | b'"') {
            let start = i;
            let mut verbatim = false;
            let mut dollars = 0;
            while let Some(c) = input.get(i) {
                match c {
                    b'$' => dollars += 1,
                    b'@' if !verbatim => verbatim = true,
                    _ => break,
                }
                i += 1;
            }
            if input.get(i) != Some(&b'"') {
                continue;
            }
            literal = true;
            let quote = i;
            let triple = !verbatim && input[i..].starts_with(b"\"\"\"");
            if triple {
                i += 3;
                i += input[i..]
                    .windows(3)
                    .position(|s| s == b"\"\"\"")
                    .map_or(input.len() - i, |pos| pos + 3);
            } else {
                i += 1;
                while i < input.len() {
                    let c = input[i];
                    i += 1;
                    if verbatim && c == b'"' && input.get(i) == Some(&b'"') {
                        i += 1
                    } else if c == b'"' {
                        break;
                    } else if !verbatim && c == b'\\' && i < input.len() {
                        i += 1
                    }
                }
            }
            if calls && dollars > 0 && remaining > 0 {
                interpolation = Some((quote + 1, dollars));
            }
            if !calls
                && dollars > 0
                && (verbatim
                    || dollars > 1
                    || !triple
                        && input[quote + 1..i]
                            .windows(2)
                            .any(|s| matches!(s, b"{{" | b"}}")))
            {
                out[start..quote].fill(b' ');
                if verbatim {
                    out[quote - 1] = b'@'
                }
            }
        } else {
            i += 1;
            continue;
        }
        if calls {
            for b in &mut out[token..i] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            if literal {
                out[token] = b'0';
            }
            if let Some((base, dollars)) = interpolation {
                for part in interpolation_ranges(&input[base..i], dollars) {
                    let span = base + part.start..base + part.end;
                    out[span.clone()].copy_from_slice(&fsharp_scan(
                        &input[span],
                        true,
                        remaining - 1,
                    ));
                }
            }
        }
    }
    out
}

#[test]
fn fsharp_attributed_conditional_code_is_not_erased() {
    let code = br##"let sample = """
#if DEBUG
[<Marker>]
#endif
"""
#if DEBUG
let visible = 3
#endif
(*
#if PRIVATE
internal
#endif
*)
"##;
    assert_eq!(fsharp(code), code);
}
