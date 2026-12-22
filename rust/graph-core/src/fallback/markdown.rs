use super::*;

fn indent(mut column: usize, text: &str) -> (usize, &str) {
    for (i, b) in text.bytes().enumerate() {
        match b {
            b' ' => column += 1,
            b'\t' => column += 4 - column % 4,
            _ => return (column, &text[i..]),
        }
    }
    (column, "")
}

fn delimiter(line: &str, item: usize) -> Option<(u8, usize)> {
    let (column, body) = indent(0, line);
    let body = body.trim_end_matches([' ', '\t', '\r']);
    let ch = *body.as_bytes().first()?;
    ((item..=item + 3).contains(&column)
        && body.len() >= 3
        && matches!(ch, 96 | b'~')
        && body.bytes().all(|b| b == ch))
    .then_some((ch, body.len()))
}

// List items establish a new column for a fence, including on the marker line.
fn enter<'a>(items: &mut Vec<usize>, line: &'a str, next: Option<&&str>) -> (usize, &'a str) {
    let (mut column, mut body) = indent(0, line.trim_end_matches('\r'));
    if body.is_empty() {
        return (0, "");
    }
    while items.last().is_some_and(|&n| column < n) {
        items.pop();
    }
    let mut item = items.last().copied().unwrap_or_default();
    if column > item + 3 || re!(r"^(?:-(?:[ \t]*-){2,}|\*(?:[ \t]*\*){2,})[ \t]*$").is_match(body) {
        return (item, "");
    }
    while let Some(marker) = re!(r"^(?:[-*+]|[0-9]{1,9}[.)])").find(body) {
        let end = column + marker.end();
        let (start, rest) = indent(end, &body[marker.end()..]);
        if start == end && !rest.is_empty() {
            break;
        }
        if rest.is_empty() && next.is_some_and(|s| s.trim_matches([' ', '\t', '\r']).is_empty()) {
            return (item, "");
        }
        if rest.is_empty() || start - end > 4 {
            items.push(end + 1);
            return (end + 1, "");
        }
        items.push(start);
        item = start;
        column = start;
        body = rest;
    }
    (item, body)
}

pub(super) fn extract(lines: &[&str], out: &mut Vec<Entity>) {
    // Suffix maxima bound lookahead even for many unmatched opening runs.
    let mut widths = [0; 2];
    let mut closes = Vec::with_capacity(lines.len());
    for line in lines.iter().rev() {
        closes.push(widths);
        if let Some((ch, n)) = delimiter(line, 0) {
            let w = &mut widths[usize::from(ch == b'~')];
            *w = (*w).max(n);
        }
    }
    let mut items = Vec::new();
    let mut active = None;
    let mut count = 0;
    for (i, &line) in lines.iter().enumerate() {
        if let Some((ch, width, item)) = active {
            let (column, body) = indent(0, line);
            if column >= item || matches!(body, "" | "\r") {
                if delimiter(line, item).is_some_and(|(c, n)| c == ch && n >= width) {
                    active = None;
                }
                continue;
            }
            active = None;
        }
        let (item, body) = enter(&mut items, line, lines.get(i + 1));
        if let Some(c) = re!(r"^(#{1,6})[\t\r\f ]+(.+)$").captures(line) {
            let name = c[2].trim_matches('#').trim();
            out.push(simple(
                "section",
                &slug(name),
                &format!("markdown heading {name}"),
                i + 1,
                i + 1,
                line.trim(),
            ));
        } else if let Some(c) = re!(r"^(\x60{3,}|~{3,})[\t\r\f ]*([A-Za-z0-9_+-]*)").captures(body)
        {
            let ch = c[1].as_bytes()[0];
            let width = c[1].len();
            if ch == 96 && body[width..].as_bytes().contains(&96)
                || item == 0 && closes[lines.len() - 1 - i][usize::from(ch == b'~')] < width
            {
                continue;
            }
            active = Some((ch, width, item));
            count += 1;
            let lang = if c[2].is_empty() { "text" } else { &c[2] };
            out.push(simple(
                "code_fence",
                &format!("code_fence_{count}_{lang}"),
                &format!("markdown code fence {lang}"),
                i + 1,
                i + 1,
                line.trim(),
            ));
        }
    }
}
