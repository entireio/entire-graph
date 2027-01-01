use super::*;
// A PHP include names a file by a string literal, optionally after
// __DIR__ or dirname(__FILE__). The directory form is relative to the
// including file. Any other expression has no static target.
pub(in crate::edges) fn php_includes(content: &str) -> Vec<String> {
    php_include_sites(content)
        .into_iter()
        .map(|(_, path)| path)
        .collect()
}

fn php_include_sites(content: &str) -> Vec<(usize, String)> {
    if !content.contains("include") && !content.contains("require") {
        return vec![];
    }
    // Strings, comments, heredocs and text outside PHP tags are blank in
    // the mask, at the same offsets: an include keyword there is text.
    let masked = php_code(content);
    // The operand is the whole path: a following `.` would concatenate.
    re!(r#"(?i)\b(?:include|require)(?:_once)?\b[ \t]*\(?[ \t]*((?:__DIR__|dirname[ \t]*\([ \t]*__FILE__[ \t]*\))[ \t]*\.[ \t]*)?(?:'([^'\\\n]+)'|"([^"\\$\n]+)")"#)
        .captures_iter(content)
        .filter_map(|c| {
            // Only a statement position: not a method, a comment or a string.
            let start = c.get(0)?.start();
            if masked.get(start..start + 7) != content.get(start..start + 7) {
                return None;
            }
            // An include is an expression: it may follow `=`, `return`, `(`,
            // `,` or `=>`. Only a member access, a declaration name or a
            // variable sigil makes the keyword something else. Newlines do
            // not end a PHP statement, so `$loader->` on the line before counts.
            let statement = |before: &str| {
                let before = before.trim_end();
                let word = before
                    .rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                    .next()
                    .unwrap_or_default();
                !(before.ends_with("->")
                    || before.ends_with("::")
                    || before.ends_with(['\\', '$'])
                    || ["function", "fn", "const"]
                        .iter()
                        .any(|k| word.eq_ignore_ascii_case(k)))
            };
            if !statement(masked.get(..start)?) {
                return None;
            }
            // What follows the literal, comments blanked: a `.` (after an
            // optional closing parenthesis) continues the path expression.
            let tail = masked.get(c.get(0)?.end()..)?.trim_start();
            let tail = tail.strip_prefix(')').map_or(tail, str::trim_start);
            if tail.starts_with('.') {
                return None;
            }
            let path = c.get(2).or_else(|| c.get(3))?.as_str().trim();
            if path.is_empty() {
                return None;
            }
            if c.get(1).is_some() {
                // `__DIR__ . 'x.php'` without a slash appends to the directory
                // name itself (`app` + `x.php`), a sibling path this scan does
                // not reconstruct: no edge rather than the wrong file.
                let rest = path.strip_prefix('/')?;
                return Some((start, format!("./{rest}")));
            }
            Some((start, path.to_owned()))
        })
        .collect()
}

// Blank every byte that is not PHP code: text outside <?php ... ?>, string
// literals (which may span lines), comments, and heredoc or nowdoc bodies.
// Quotes and newlines stay, so offsets and line starts are preserved.
pub(in crate::edges) fn php_code(content: &str) -> String {
    let b = content.as_bytes();
    let mut out = b.to_vec();
    let mut blank = |from: usize, to: usize| {
        for byte in &mut out[from..to.min(b.len())] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let (mut i, mut code) = (0, false);
    while i < b.len() {
        let rest = &b[i..];
        if !code {
            let tag = [&b"<?php"[..], b"<?="]
                .into_iter()
                .find(|t| rest.len() >= t.len() && rest[..t.len()].eq_ignore_ascii_case(t))
                .map_or(if rest.starts_with(b"<?") { 2 } else { 0 }, <[u8]>::len);
            if tag > 0 {
                code = true;
                i += tag;
            } else {
                blank(i, i + 1);
                i += 1;
            }
            continue;
        }
        match rest {
            [b'?', b'>', ..] => {
                code = false;
                i += 2;
            }
            [q @ (b'\'' | b'"' | b'`'), ..] => {
                let mut j = i + 1;
                while j < b.len() && b[j] != *q {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                blank(i + 1, j);
                i = j + 1;
            }
            [b'/', b'*', ..] => {
                let end = content[i + 2..]
                    .find("*/")
                    .map_or(b.len(), |e| i + 2 + e + 2);
                blank(i, end);
                i = end;
            }
            [b'/', b'/', ..] | [b'#', ..] if !rest.starts_with(b"#[") => {
                let line = content[i..].find('\n').map_or(b.len(), |e| i + e);
                let end = content[i..line].find("?>").map_or(line, |e| i + e);
                blank(i, end);
                i = end;
            }
            [b'<', b'<', b'<', ..] => {
                let header = &content[i + 3..];
                let label = header
                    .trim_start_matches([' ', '\t'])
                    .trim_start_matches(['\'', '"']);
                let label: String = label
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let body = content[i..].find('\n').map_or(b.len(), |e| i + e + 1);
                if label.is_empty() {
                    i += 3;
                    continue;
                }
                // The body ends at a line whose first token is the label.
                let mut end = b.len();
                let mut at = body;
                while at < b.len() {
                    let line_end = content[at..].find('\n').map_or(b.len(), |e| at + e);
                    let line = content[at..line_end].trim_start();
                    if line.strip_prefix(label.as_str()).is_some_and(|after| {
                        !after.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                    }) {
                        end = at + (content[at..line_end].len() - line.len()) + label.len();
                        break;
                    }
                    at = line_end + 1;
                }
                blank(body, end);
                i = end;
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

// PHP's namespace scanner expands groups into individual specs. Strip
// the marker and local alias only for identity, keeping the spec as evidence.
pub(in crate::edges) fn php_function_path(spec: &str) -> Option<&str> {
    let mut parts = spec.split_whitespace();
    if !parts.next()?.eq_ignore_ascii_case("function") {
        return None;
    }
    let path = parts.next()?.trim_start_matches('\\');
    (!path.is_empty()).then_some(path)
}

pub(super) fn scan_includes(f: &File, content: &str, imports_found: &mut ImportSpecs) {
    for (at, spec) in php_include_sites(content) {
        imports_found.record(f, &spec, at);
    }
}
