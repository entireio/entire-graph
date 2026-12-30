//! Groovy uses a structural scan in the production provider. Preserve source
//! line spans while masking string literals and comments for brace matching.
use super::*;
use crate::next::pattern::Regex;
use std::sync::LazyLock;

fn masked(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    let mut i = 0;
    while i < src.len() {
        let rest = &src[i..];
        let (op, close): (&[u8], &[u8]) = if rest.starts_with(b"//") {
            (b"//", b"\n")
        } else if rest.starts_with(b"/*") {
            (b"/*", b"*/")
        } else if rest.starts_with(b"$/") {
            (b"$/", b"/$")
        } else if rest.starts_with(b"'''") || (rest.len() >= 3 && rest[..3] == [34; 3]) {
            (&rest[..3], &rest[..3])
        } else if matches!(rest[0], 39 | 34) {
            (&rest[..1], &rest[..1])
        } else if rest[0] == b'/'
            && trim(&out[..i])
                .last()
                .is_some_and(|b| matches!(*b, b'=' | b'(' | b',' | b'['))
        {
            (b"/", b"/")
        } else {
            i += 1;
            continue;
        };
        let start = i;
        i += op.len();
        while i < src.len() && !src[i..].starts_with(close) {
            if src[i] == b'\\' && i + 1 < src.len() && src[i + 1] != b'\n' {
                i += 1
            }
            i += 1
        }
        i = (i + close.len()).min(src.len());
        for b in &mut out[start..i] {
            if *b != b'\n' {
                *b = b' '
            }
        }
    }
    out
}

// GroovyParser.g4 permits annotation arguments, including named values,
// before each formal. Hide their balanced argument lists in the header
// view only. Keep the original signature for keys and parameter metadata.
fn without_annotations(header: &str) -> Option<String> {
    let mut bytes = masked(header.as_bytes());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'.'))
        {
            i += 1;
        }
        if i == start + 1 {
            return None;
        }
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if bytes.get(i) == Some(&b'(') {
            i += 1;
            let mut depth = 1;
            while depth > 0 {
                match bytes.get(i)? {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
        }
        bytes[start..i].fill(b' ');
    }
    String::from_utf8(bytes).ok()
}

#[path = "groovy_overloads.rs"]
mod overloads;
pub(crate) use overloads::fixed_calls;

pub(super) fn parse(path: &str, src: &[u8]) -> Parsed {
    static TYPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(class|interface|record|enum|trait)\s+([\w$]+)"));
    static METHOD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"([\w$]+|"[^"]+"|'[^']+')\s*\([^()]*\)(?:\s*throws\s+[\w., ]+)?$"#)
    });
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?:(?:public|static|private|final|protected|volatile|transient)\s+)*([\w$.<>\[\],?]+)\s+([\w$]+)\s*(?:=|$)",
        )
    });
    let mut result = Parsed::default();
    let mut stack: Vec<Option<usize>> = vec![];
    let mut error = false;
    let mut start = 0;
    let mut line = 1;
    let mut first = 1;
    let masked = masked(src);
    for (pos, b) in masked.iter().copied().chain([b'\n']).enumerate() {
        if !matches!(b, b'{' | b'}' | b';' | b'\n') {
            continue;
        }
        let mut current = None;
        let head = String::from_utf8_lossy(&masked[start..pos]);
        let header = head.trim();
        let container = stack
            .last()
            .copied()
            .flatten()
            .map(|id| &result.entities[id]);
        if stack.is_empty()
            || container.is_some_and(|e| {
                matches!(
                    e.kind.as_str(),
                    "class" | "interface" | "enum" | "record" | "trait"
                )
            })
        {
            let original = String::from_utf8_lossy(&src[start..pos]);
            let mut e = Entity {
                start_line: first,
                end_line: line,
                signature: normalize(&original),
                ..Default::default()
            };
            let annotated = header
                .split_once('(')
                .is_some_and(|(_, params)| params.contains('@'))
                .then(|| without_annotations(&original))
                .flatten();
            let header = annotated.as_deref().unwrap_or(header).trim();
            if let Some(cap) = TYPE.captures(header) {
                e.kind = cap[1].into();
                e.name = cap[2].into()
            } else if let Some(cap) =
                METHOD.captures(annotated.as_deref().unwrap_or(&original).trim())
            {
                let name = cap[1].trim_matches(['"', 39 as char]);
                if !matches!(
                    name,
                    "if" | "switch" | "while" | "catch" | "for" | "synchronized"
                ) && !header.contains('=')
                    && (b == b'{' || header.split('(').next().is_some_and(|s| s.contains(' ')))
                {
                    e.kind = if container.is_some() {
                        "method"
                    } else {
                        "function"
                    }
                    .into();
                    e.name = name.into();
                }
            } else if let Some(cap) = FIELD.captures(header) {
                if !matches!(&cap[1], "package" | "import" | "return" | "throw" | "new") {
                    e.kind = if container.is_some() {
                        "field"
                    } else {
                        "variable"
                    }
                    .into();
                    e.name = cap[2].into();
                    let ty = if &cap[1] == "def" { "" } else { &cap[1] };
                    e.signature = format!("{} {}", &cap[2], ty).trim().to_owned();
                    e.body_hash = hash(ty);
                }
            }
            if !e.name.is_empty() {
                // Nested types are unqualified; their fields and methods
                // use the immediate type name, matching groovyScanner.emitType.
                if let Some(parent) =
                    container.filter(|_| matches!(e.kind.as_str(), "field" | "method"))
                {
                    e.name = format!("{}.{}", parent.name, e.name)
                }
                current = Some(result.entities.len());
                result.entities.push(e)
            }
        }
        if b == b'{' {
            stack.push(current)
        }
        if b == b'}' {
            match stack.pop() {
                Some(Some(id)) => result.entities[id].end_line = line,
                None => error = true,
                _ => {}
            }
        }
        if b == b'\n' {
            line += 1
        }
        start = pos + 1;
        first = line;
    }
    let text = String::from_utf8_lossy(src);
    let lines: Vec<_> = text.split('\n').collect();
    for entity in &mut result.entities {
        if entity.body_hash.is_empty() {
            let block = lines[entity.start_line - 1..entity.end_line].join("\n");
            entity.body_hash = hash(&normalize(&block));
            entity.fingerprint = fingerprint(entity, &block)
        } else {
            entity.fingerprint = hash(&normalize(&entity.signature))
        }
    }
    if error || !stack.is_empty() {
        result.failures.push(diagnostic(path,"E_PARSE_ERROR","structural Groovy scan found unbalanced braces after literal masking; extraction may be incomplete".into()))
    }
    result
        .entities
        .sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));
    result
}
