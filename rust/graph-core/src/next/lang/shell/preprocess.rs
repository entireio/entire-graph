use super::*;

pub(in super::super) fn bash(input: &[u8]) -> Vec<u8> {
    let mut src = input.to_vec();
    replace(&mut src, &COMMAND, b"\"\"");
    let mut offsets = Vec::new();
    for m in SUBSTRING.find_iter(&src) {
        let Some(colon) = m.as_bytes().iter().position(|&b| b == b':') else {
            continue;
        };
        let start = m.start() + colon + 1;
        offsets.extend(
            VARIABLE
                .find_iter(&src[start..m.end()])
                .map(|v| start + v.start()..start + v.end()),
        );
    }
    for pos in offsets {
        src[pos].fill(b'0')
    }
    let positions: Vec<_> = SPLICE
        .captures_iter(&src)
        .filter_map(|m| {
            let prev = super::super::trim(&src[m.get(0)?.start()..m.get(1)?.start()]);
            let word = prev.rsplit(u8::is_ascii_whitespace).next()?;
            (!word.starts_with(b"-")).then_some(m.get(1)?.range())
        })
        .collect();
    for pos in positions {
        pad(&mut src[pos], b"= xx")
    }
    replace(&mut src, &DUPLEX, b"");
    let positions: Vec<_> = BASE
        .captures_iter(&src)
        .filter_map(|m| Some(m.get(1)?.range()))
        .collect();
    for pos in positions {
        src[pos].fill(b' ')
    }
    replace(&mut src, &GLOB, b"\"x\"");
    replace(&mut src, &NESTED, b"\"1\"");
    let mut skip = Vec::new();
    for raw in src.split_mut(|&b| b == b'\n') {
        let len = raw.len() - usize::from(raw.ends_with(b"\r"));
        let text = &mut raw[..len];
        if !skip.is_empty() {
            if super::super::trim(text) == skip {
                skip.clear()
            }
            text.fill(b' ');
            continue;
        }
        let indent = text
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t'))
            .count();
        if let Some(m) = HEREDOC.captures(text) {
            skip = m[1].to_owned();
            let paren = super::super::trim(text).starts_with(b"(");
            pad(
                &mut text[indent..],
                if paren { b"(true) || true" } else { b"true" },
            );
        }
        let pattern = b"${(@f)\"$(";
        if text.windows(pattern.len()).any(|s| s == pattern) {
            pad(&mut text[indent..], b"completions=(\"x\")")
        }
    }
    src
}

pub(super) fn first_token(src: &[u8]) -> usize {
    let mut i = if src.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    };
    while i < src.len() {
        if src[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if src[i..].starts_with(b"//") {
            i += src[i..]
                .iter()
                .position(|&b| b == b'\n')
                .unwrap_or(src.len() - i);
        } else if src[i..].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
            while i < src.len() && depth > 0 {
                if src[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2
                } else if src[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2
                } else {
                    i += 1
                }
            }
        } else {
            break;
        }
    }
    i
}

pub(in super::super) fn zsh(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    let mut i = 0;
    while i + 1 < src.len() {
        if src[i..].starts_with(b">|") {
            out[i + 1] = b' '
        }
        if !src[i..].starts_with(b"${") {
            i += 1;
            continue;
        }
        let mut depth = 1;
        let start = i;
        i += 2;
        while depth > 0 && i < src.len() {
            match src[i] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        if depth != 0 {
            break;
        }
        let inner = &src[start + 2..i - 1];
        if matches!(inner.first(), Some(b'(' | b'+'))
            || [
                &b"${"[..],
                b":#",
                b":|",
                b":gs",
                b":h",
                b"[(I",
                b"[(r",
                b"[(R",
            ]
            .iter()
            .any(|token| inner.windows(token.len()).any(|w| w == *token))
        {
            pad(&mut out[start..i], b"0")
        }
    }
    for line in out.split_mut(|&b| b == b'\n') {
        match line.trim_ascii() {
            b"() {" => pad(line, b"f(){"),
            b"function {" => pad(line, b"anon() {"),
            _ => {}
        }
    }
    bash(&out)
}
