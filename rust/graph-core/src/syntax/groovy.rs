//! Groovy uses a structural scan in the production provider. Preserve source
//! line spans while masking string literals and comments for brace matching.
use super::*;
use regex::Regex;
use std::sync::LazyLock;

// A pattern written in this file.
fn pattern(text: &str) -> Regex {
    Regex::new(text).unwrap()
}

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

/// The outline of a file for the bare-call reach rule, by its braces: every
/// block is a type or a method with a header read whole, or unknown.
pub(super) fn outline(src: &[u8]) -> shape::Shape {
    use shape::{Kind, Scope, Shape};
    static KEYWORD: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"(?:^|\s)@?(?:class|interface|trait|enum|record)\s+[\w$]"));
    static TYPE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"^\s*@?(?:class|interface|trait|enum|record)\s+([\w$]+)\s*(?:\([^()]*\)\s*)?(?:\bextends\s+([\w$.,\s]+?)\s*)??(?:\bimplements\s+([\w$.,\s]+?)\s*)?$",
        )
    });
    // The annotations and modifiers right before a declaration.
    static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?:@[\w.]+(?:\s*\([^()]*\))?\s*|\b(?:public|private|protected|static|final|abstract|sealed|strictfp)\s+)*$",
        )
    });
    static MARK: LazyLock<Regex> = LazyLock::new(|| pattern(r"@([\w.]+)"));
    static METHOD: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?:^|\n)[ \t]*((?:(?:@[\w.]+(?:\([^()]*\))?|[\w$.<>\[\],?]+)\s+)*)([\w$]+)\s*\([^()]*\)\s*(?:throws\s+[\w.,\s]+)?$",
        )
    });
    static ADDS: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"@(?:\w+\.)*(?:Delegate|Mixin)\b|\b(?:methodMissing|invokeMethod|propertyMissing|metaClass|mixin)\b",
        )
    });
    let masked = masked(src);
    let text = String::from_utf8_lossy(&masked);
    let mut out = Shape::default();
    if text.len() != masked.len() {
        out.errors.push(0..src.len());
        return out;
    }
    let mut stack: Vec<usize> = vec![];
    let mut start = 0;
    for (at, b) in masked.iter().copied().enumerate() {
        if !matches!(b, b'{' | b'}' | b';') {
            continue;
        }
        let head = &text[start..at];
        start = at + 1;
        if b == b'}' {
            let Some(id) = stack.pop() else {
                out.errors.push(0..src.len());
                return out;
            };
            let scope = &mut out.scopes[id];
            scope.span.end = at + 1;
            scope.adds = scope.kind == Kind::Type && ADDS.is_match(&text[scope.span.start..at]);
        }
        if b != b'{' {
            continue;
        }
        let parent = stack.last().copied();
        let outer = parent.map(|id: usize| out.scopes[id].kind);
        let mut scope = Scope {
            kind: Kind::Closure,
            span: at..src.len(),
            parent,
            name: String::new(),
            bases: None,
            marks: vec![],
            adds: false,
        };
        if matches!(outer, None | Some(Kind::Type)) {
            let read = KEYWORD.find_iter(head).last().and_then(|m| {
                let c = shape_generics(&head[m.start()..]);
                let c = TYPE.captures(&c)?;
                let names = |i: usize| c.get(i).map_or("", |m| m.as_str()).to_owned();
                Some((m.start(), names(1), format!("{},{}", names(2), names(3))))
            });
            if let Some((from, name, bases)) = read {
                let before = &head[..from + 1];
                let first = BEFORE.find(before).map_or(before.len(), |m| m.start());
                scope.kind = Kind::Type;
                scope.span.start = start - 1 - head.len() + first;
                scope.name = name;
                scope.marks = MARK
                    .captures_iter(&before[first..])
                    .map(|c| c[1].rsplit('.').next().unwrap_or_default().to_owned())
                    .collect();
                let list = bases.split(',').map(str::trim).filter(|b| !b.is_empty());
                scope.bases = list
                    .map(|b| {
                        (!b.contains(char::is_whitespace))
                            .then(|| b.rsplit('.').next().unwrap_or(b).to_owned())
                    })
                    .collect();
            } else if let Some(c) = METHOD.captures(head) {
                let constructor = parent.is_some_and(|id| out.scopes[id].name == c[2]);
                if !matches!(
                    &c[2],
                    "if" | "switch" | "while" | "catch" | "for" | "synchronized"
                ) && (constructor || !c[1].trim().is_empty())
                {
                    scope.kind = Kind::Function;
                    scope.name = c[2].to_owned();
                }
            }
        }
        stack.push(out.scopes.len());
        out.scopes.push(scope);
    }
    if !stack.is_empty() {
        out.errors.push(0..src.len());
    }
    out
}

// Text without its balanced angle brackets.
fn shape_generics(text: &str) -> String {
    let mut depth = 0usize;
    text.chars()
        .filter(|ch| {
            let inside = depth > 0;
            match ch {
                '<' => depth += 1,
                '>' => depth = depth.saturating_sub(1),
                _ => return !inside,
            }
            false
        })
        .collect()
}

pub(super) fn parse(path: &str, src: &[u8]) -> Parsed {
    static TYPE: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"\b(class|interface|record|enum|trait)\s+([\w$]+)"));
    static METHOD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"([\w$]+|"[^"]+"|'[^']+')\s*\([^()]*\)(?:\s*throws\s+[\w., ]+)?$"#).unwrap()
    });
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(?:public|static|private|final|protected|volatile|transient)\s+)*([\w$.<>\[\],?]+)\s+([\w$]+)\s*(?:=|$)").unwrap()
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
            if let Some(cap) = TYPE.captures(header) {
                e.kind = cap[1].into();
                e.name = cap[2].into()
            } else if let Some(cap) = METHOD.captures(original.trim()) {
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
