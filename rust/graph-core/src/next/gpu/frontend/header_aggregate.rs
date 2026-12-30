//! Non-nested C records, enums and simple aliases. Body boundaries come
//! from device delimiter links. Require a complete declarator in each field.
use super::{ordinary_name, ty, Token};
use crate::model::{hash, normalize, Entity};

fn numeric(s: &str) -> bool {
    if let Some(digits) = s.strip_prefix("0x") {
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit())
    } else {
        !s.is_empty() && (!s.starts_with('0') || s == "0") && s.bytes().all(|b| b.is_ascii_digit())
    }
}

fn enumeration(src: &str, body: &[Token]) -> Option<()> {
    let mut parts = body.iter().filter(|t| !matches!(t.kind, 5 | 6)).peekable();
    loop {
        if !ordinary_name(parts.next()?.text(src)) {
            return None;
        }
        if parts.peek().is_some_and(|t| t.text(src) == "=") {
            parts.next();
            let value = parts.next()?.text(src);
            if !numeric(value) && !ordinary_name(value) {
                return None;
            }
        }
        match parts.next() {
            None => break,
            Some(t) if t.text(src) == "," => {
                if parts.peek().is_none() {
                    break;
                }
            }
            _ => return None,
        }
    }
    Some(())
}

// Track only line starts of emitted entities. Callers pass the starting
// line of the outer declaration to avoid rescanning the file for each item.
fn entity(
    src: &str,
    span: &[Token],
    name: Token,
    kind: &str,
    start_line: usize,
    header_end: usize,
) -> Option<Entity> {
    let start = span.first()?.start as usize;
    let end = span.last()?.end as usize;
    let block = &src[start..end];
    let line =
        |offset: usize| start_line + src[start..offset].bytes().filter(|b| *b == b'\n').count();
    let mut e = Entity {
        name: name.text(src).into(),
        kind: kind.into(),
        source_start_byte: start,
        source_end_byte: end,
        start_line,
        end_line: line(end),
        name_line: line(name.start as usize),
        signature: normalize(&src[start..header_end])
            .trim_end_matches([';', ' '])
            .into(),
        body_hash: hash(&normalize(block)),
        ..Default::default()
    };
    e.fingerprint = crate::syntax::fingerprint(&e, block);
    Some(e)
}

pub(super) fn alias(src: &str, tokens: &[Token], line: usize, out: &mut Vec<Entity>) -> Option<()> {
    let name = tokens.get(tokens.len().checked_sub(2)?)?;
    ty(src, &tokens[1..tokens.len() - 1], true)?;
    out.push(entity(
        src,
        tokens,
        *name,
        "type",
        line,
        tokens.last()?.start as usize,
    )?);
    Some(())
}

pub(super) fn record(
    src: &str,
    tokens: &[Token],
    start: usize,
    mut line: usize,
    out: &mut Vec<Entity>,
) -> Option<usize> {
    let kind = tokens[start].text(src);
    let name = tokens[start + 1];
    let open = tokens[start + 2];
    let close = open.mate as usize;
    if name.tag != 2
        || !ordinary_name(name.text(src))
        || close <= start + 2
        || tokens.get(close)?.text(src) != "}"
        || tokens.get(close + 1)?.text(src) != ";"
    {
        return None;
    }
    let body = &tokens[start + 3..close];
    if body
        .iter()
        .any(|t| matches!(t.kind, 5 | 6) && t.text(src).contains('#'))
    {
        return None;
    }
    out.push(entity(
        src,
        &tokens[start..=close],
        name,
        kind,
        line,
        open.start as usize,
    )?);
    if kind == "enum" {
        enumeration(src, body)?;
    } else {
        let mut prior = tokens[start].start as usize;
        let mut i = 0;
        while i < body.len() {
            if matches!(body[i].kind, 5 | 6) {
                i += 1;
                continue;
            }
            let end = i + body[i..].iter().position(|t| t.text(src) == ";")?;
            let field = &body[i..end];
            ty(src, field, true)?;
            let id = *field.last()?;
            let first = field.first()?.start as usize;
            line += src[prior..first].bytes().filter(|b| *b == b'\n').count();
            prior = first;
            let mut e = entity(
                src,
                &body[i..=end],
                id,
                "field",
                line,
                body[end].start as usize,
            )?;
            let type_start = usize::from(field[0].text(src) == "const");
            let split = field
                .iter()
                .position(|t| t.text(src) == "*")
                .unwrap_or(field.len() - 1);
            let field_type = &src[field[type_start].start as usize..field[split - 1].end as usize];
            let spelling = &src[field[split].start as usize..id.end as usize];
            e.signature = format!("{spelling} {field_type}");
            e.body_hash =
                hash(format!("{field_type} {}", spelling.replacen(&e.name, "", 1)).trim());
            e.fingerprint = hash(&normalize(&e.signature));
            e.name = format!("{}.{}", name.text(src), e.name);
            out.push(e);
            i = end + 1;
        }
    }
    Some(close + 2)
}
