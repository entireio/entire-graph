//! Schema fields retain the declaring type in their ID. A schema mapping can
//! change the operation name used by the signature without changing the ID.
use super::*;
use std::collections::HashMap;

fn skip(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b',' => i += 1,
            b'#' => {
                while i < bytes.len() && !matches!(bytes[i], b'\r' | b'\n') {
                    i += 1;
                }
            }
            b'"' if bytes[i..].starts_with(b"\"\"\"") => {
                i += 3;
                let Some(pos) = bytes[i..].windows(3).position(|w| w == b"\"\"\"") else {
                    return bytes.len();
                };
                i += pos + 3;
            }
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    let b = bytes[i];
                    i += 1;
                    if b == b'"' {
                        break;
                    }
                    if b == b'\\' {
                        i += 1;
                    }
                }
            }
            _ => break,
        }
    }
    i
}

fn closing(bytes: &[u8], mut i: usize, left: u8, right: u8) -> Option<usize> {
    let mut depth = 1usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'"' || b == b'#' {
            i = skip(bytes, i);
            continue;
        }
        if b == left {
            depth += 1;
        }
        if b == right {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

pub(super) fn fields(text: &str, out: &mut Vec<Entity>) {
    let b = text.as_bytes();
    let mut roots = HashMap::new();
    for m in re!(r"\bschema\b[^{]*\{").find_iter(text) {
        let Some(end) = closing(b, m.end(), b'{', b'}') else {
            continue;
        };
        for op in re!(r"\b(query|mutation|subscription)\s*:\s*([_A-Za-z][_0-9A-Za-z]*)\b")
            .captures_iter(&text[m.end()..end])
        {
            roots.insert(op[2].to_owned(), op[1].to_owned());
        }
    }
    let mut seen = HashSet::new();
    let lines: Vec<_> = text.match_indices('\n').map(|(i, _)| i).collect();
    for c in re!(r"\b(?:extend\s+)?type\s+([_A-Za-z][_0-9A-Za-z]*)\b[^{]*\{").captures_iter(text) {
        let Some(c_match0) = c.get(0) else {
            continue;
        };
        let mut i = c_match0.end();
        let Some(end) = closing(b, i, b'{', b'}') else {
            continue;
        };
        let ty = &c[1];
        let op = roots.get(ty).map_or(ty, String::as_str).to_lowercase();
        while i < end {
            i = skip(b, i);
            if i >= end {
                break;
            }
            if !b[i].is_ascii_alphabetic() && b[i] != b'_' {
                i += 1;
                continue;
            }
            let start = i;
            while i < end && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let field = &text[start..i];
            i = skip(b, i);
            if b.get(i) == Some(&b'(') {
                let Some(close) = closing(&b[..end], i + 1, b'(', b')') else {
                    break;
                };
                i = skip(b, close + 1);
            }
            if b.get(i) != Some(&b':') {
                continue;
            }
            i += 1;
            let (mut depth, mut typed) = (0usize, false);
            while i < end {
                match b[i] {
                    b'[' => {
                        depth += 1;
                        typed = true;
                    }
                    b']' => {
                        depth = depth.saturating_sub(1);
                        typed = true;
                    }
                    b'#' | b'\n' | b'\r' if typed && depth == 0 => break,
                    b'#' => {
                        i = skip(&b[..end], i);
                        continue;
                    }
                    b'\r' | b'\n' | b' ' | b'\t' => {}
                    _ => typed = true,
                }
                i += 1;
            }
            let name = format!("{ty}.{field}");
            if seen.insert(name.clone()) {
                out.push(Entity {
                    kind: "graphql_schema_field".into(),
                    name,
                    signature: format!("GraphQL schema {op} {field}"),
                    start_line: lines.partition_point(|&line| line < start) + 1,
                    end_line: lines.partition_point(|&line| line < i) + 1,
                    body_hash: hash(&normalize(&text[start..i])),
                    ..Default::default()
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn operation_override_and_multiline_arguments() {
        let mut out = Vec::new();
        super::fields("schema { query: Root }\ntype Root {\n \"doc\" item(\n id: ID!\n ): Item\n}\nextend type Root { item: Item }\n",&mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "Root.item");
        assert_eq!(out[0].signature, "GraphQL schema query item");
        assert_eq!((out[0].start_line, out[0].end_line), (3, 5));
    }
}
