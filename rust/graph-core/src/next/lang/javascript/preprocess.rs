use super::*;

pub(in super::super) fn typescript(input: &[u8], tsx: bool) -> Vec<u8> {
    typescript_source(input, tsx, false)
}

pub(in super::super) fn typescript_source(input: &[u8], tsx: bool, keep_generics: bool) -> Vec<u8> {
    let mut masked = input.to_vec();
    for m in BARE_IMPORT.captures_iter(input) {
        let Some(keyword) = m.get(1) else {
            continue;
        };
        masked[keyword.range()].fill(b'_');
    }
    for m in UNIQUE.captures_iter(input) {
        let Some(marker) = m.get(1) else {
            continue;
        };
        masked[marker.end() - 1] = b'E';
    }
    let imports: Vec<_> = TYPE_IMPORT.find_iter(&masked).map(|m| m.range()).collect();
    for range in imports {
        let span = &mut masked[range];
        for b in span.iter_mut() {
            if !matches!(*b, b'\n' | b'\r') {
                *b = b' '
            }
        }
        span[..3].copy_from_slice(b"any");
    }
    let exports: Vec<_> = EXPORT
        .captures_iter(&masked)
        .filter_map(|m| Some(m.get(2)?.range()))
        .collect();
    for range in exports {
        masked[range].fill(b' ');
    }
    let mut generic = false;
    let mut ret = false;
    for raw in masked.split_mut(|&b| b == b'\n') {
        let len = raw.len() - usize::from(raw.ends_with(b"\r"));
        let line = &mut raw[..len];
        if generic {
            let t = super::super::trim(line);
            if t.is_empty() || ends(t, ret) {
                generic = false;
                ret = false;
                if t.is_empty() {
                    continue;
                }
            } else if t.starts_with(b"):") || t.starts_with(b") =>") {
                ret = true
            }
            line.fill(b' ');
            continue;
        }
        if let Some(m) = KEYWORD.captures(line) {
            let Some(keyword) = m.get(1) else {
                continue;
            };
            let pos = keyword.end();
            line[pos + 1] = b'i';
        }
        if tsx {
            continue;
        }
        if line.windows(8).any(|s| s == b"accessor") {
            let positions: Vec<_> = ACCESSOR
                .captures_iter(line)
                .filter_map(|m| Some(m.get(1)?.end()))
                .collect();
            for pos in positions {
                line[pos] = b'R';
            }
        }
        let t = super::super::trim(line);
        if !keep_generics && (t == b"<" || (t.starts_with(b"<") && t.ends_with(b"("))) {
            generic = true;
            line.fill(b' ');
        }
    }
    masked
}

pub(super) fn ends(t: &[u8], ret: bool) -> bool {
    if ret && t == b">" {
        return true;
    }
    if t.ends_with(b"<") || t.ends_with(b",") {
        return false;
    }
    t.starts_with(b"):") && !t.ends_with(b"(") || t.starts_with(b") =>")
}

pub(in super::super) fn jsx(root: Node, src: &mut [u8]) -> bool {
    if !src.contains(&b'&') {
        return false;
    }
    let mut stack = vec![(root, 0)];
    let mut changed = false;
    let mut scanned = vec![false; src.len()];
    while let Some((parent, depth)) = stack.pop() {
        if depth >= super::super::LIMIT {
            continue;
        }
        for n in parent.all_children() {
            if n.has_error() {
                stack.push((n, depth + 1));
            }
            let (mut i, end) = match n.ty() {
                b"string" if parent.ty() == b"jsx_attribute" && n.has_error() => {
                    let begin = n.start();
                    let Some(&quote @ (b'\'' | b'"')) = src.get(begin) else {
                        continue;
                    };
                    if n.end() <= begin + 1 {
                        continue;
                    }
                    let body = &src[begin + 1..n.end()];
                    let size = body.iter().position(|&b| b == quote).unwrap_or(body.len());
                    (begin + 1, begin + 1 + size)
                }
                ty if matches!(ty, b"jsx_text" | b"jsx_opening_element")
                    || parent.ty() == b"jsx_element"
                        && matches!(
                            ty,
                            b"jsx_element"
                                | b"jsx_self_closing_element"
                                | b"jsx_expression"
                                | b"html_character_reference"
                        ) =>
                {
                    let mut pos = n.end();
                    while pos < src.len() && src[pos].is_ascii_whitespace() {
                        pos += 1
                    }
                    if src.get(pos) != Some(&b'&') {
                        continue;
                    }
                    let mut end = pos;
                    while end < src.len()
                        && !scanned[end]
                        && !matches!(src[end], b'<' | b'>' | b'{' | b'}')
                    {
                        scanned[end] = true;
                        end += 1;
                    }
                    (pos, end)
                }
                _ => continue,
            };
            while i < end {
                if src[i] == b'&' && !REFERENCE.is_match(&src[i..]) {
                    src[i] = b' ';
                    changed = true
                }
                i += 1;
            }
        }
    }
    changed
}
