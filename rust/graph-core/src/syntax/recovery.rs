//! Supplemental JavaScript and TypeScript declarations. The production
//! fallback sees raw source for assignments and stripped source for defaults.
use super::{fingerprint, hash, normalize, trim, Entity};
use crate::c::strip;
use regex::bytes::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

macro_rules! pattern {
    ($id:ident, $pat:literal) => {
        static $id: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!("(?-u)", $pat)).unwrap());
    };
}
pattern!(
    VARIABLE,
    r"(?m)^[ \t]*export\s+(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*="
);
pattern!(
    METHOD,
    r"(?m)^[ \t]*((?:[A-Za-z_$][A-Za-z0-9_$]*\s*\.\s*)+[A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?function(?:\s+[A-Za-z_$][A-Za-z0-9_$]*)?\s*\("
);
pattern!(
    DEFAULT,
    r"(?m)^[ \t]*export\s+default\s+(async\s+)?(function\s*\*?\s*\(|\([^)]*\)\s*=>|[A-Za-z_$][\w$]*\s*=>|class\s*\{)"
);

fn line(src: &[u8], pos: usize) -> usize {
    1 + src[..pos].iter().filter(|&&b| b == b'\n').count()
}
fn skip(src: &[u8], mut pos: usize) -> usize {
    while matches!(src.get(pos), Some(b' ' | b'\n' | b'\r' | b'\t')) {
        pos += 1
    }
    pos
}
fn delimiter(src: &[u8], start: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0;
    let mut quote = 0;
    let mut i = start;
    while i < src.len() {
        let c = src[i];
        if quote != 0 {
            if c == quote {
                quote = 0
            } else if c == b'\\' {
                i += 1
            }
        } else if matches!(c, b'\'' | b'"' | b'`') {
            quote = c
        } else if c == open {
            depth += 1
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn variable_end(masked: &[u8], start: usize) -> usize {
    let mut depth = [0usize; 3];
    for (i, &c) in masked.iter().enumerate().skip(start) {
        match c {
            b'(' => depth[0] += 1,
            b'[' => depth[1] += 1,
            b'{' => depth[2] += 1,
            b')' => depth[0] = depth[0].saturating_sub(1),
            b']' => depth[1] = depth[1].saturating_sub(1),
            b'}' => depth[2] = depth[2].saturating_sub(1),
            b',' | b';' | b'\n' if depth == [0, 0, 0] => return i,
            _ => {}
        }
    }
    masked.len()
}

fn default_body(masked: &[u8], mut pos: usize) -> Option<usize> {
    match masked[pos - 1] {
        b'{' => return Some(pos - 1),
        b'(' => pos = delimiter(masked, pos - 1, b'(', b')')? + 1,
        _ => {}
    }
    pos = skip(masked, pos);
    if masked.get(pos) != Some(&b':') {
        return (masked.get(pos) == Some(&b'{')).then_some(pos);
    }
    // A type literal can itself contain braces before the function body.
    loop {
        let at = pos + masked[pos..].iter().position(|&b| b == b'{')?;
        let pre = trim(&masked[..at]);
        let word = pre
            .rsplit(|c| !c.is_ascii_alphanumeric() && !matches!(c, b'_' | b'$'))
            .next()
            .unwrap_or_default();
        let in_type = matches!(
            pre.last(),
            Some(b':' | b'|' | b'&' | b'<' | b',' | b'(' | b'[' | b'?')
        ) || pre.ends_with(b"=>")
            || matches!(
                word,
                b"readonly"
                    | b"keyof"
                    | b"extends"
                    | b"infer"
                    | b"typeof"
                    | b"is"
                    | b"asserts"
                    | b"in"
                    | b"out"
            );
        if !in_type {
            return Some(at);
        }
        pos = delimiter(masked, at, b'{', b'}')? + 1;
    }
}

fn first_line(src: &[u8], start: usize, kind: &str, name: String) -> Entity {
    let end = start
        + src[start..]
            .iter()
            .position(|&b| b == b'\n')
            .unwrap_or(src.len() - start);
    let start_line = line(src, start);
    Entity {
        name,
        kind: kind.into(),
        signature: String::from_utf8_lossy(trim(&src[start..end])).into_owned(),
        source_start_byte: start,
        source_end_byte: end,
        start_line,
        end_line: start_line,
        ..Default::default()
    }
}
fn set_block(entity: &mut Entity, block: &[u8]) {
    let text = String::from_utf8_lossy(block);
    entity.body_hash = hash(&normalize(&text));
    entity.fingerprint = fingerprint(entity, &text);
}

// Declaration recovery and import resolution must agree on the synthetic
// name, including the first-dot rule for files such as loader.worker.ts.
pub(crate) fn anonymous_default<'p, 's>(
    path: &'p str,
    masked: &'s [u8],
) -> Option<(&'p str, regex::bytes::Captures<'s>)> {
    let captures = DEFAULT.captures(masked)?;
    let base = path.rsplit('/').next()?;
    let name = base
        .split_once('.')
        .filter(|(head, _)| !head.is_empty())
        .map_or(base, |(head, _)| head);
    (!name.is_empty()).then_some((name, captures))
}

pub(super) fn supplement(path: &str, src: &[u8], entities: &mut Vec<Entity>) {
    let mut seen: HashSet<_> = entities
        .iter()
        .map(|e| (e.kind.clone(), e.name.clone()))
        .collect();
    let masked = strip(src);
    for m in VARIABLE.captures_iter(src) {
        let key = m.get(1).unwrap();
        let name = String::from_utf8_lossy(key.as_bytes()).into_owned();
        if !seen.insert(("variable".into(), name.clone())) {
            continue;
        }
        let mut e = first_line(src, m.get(0).unwrap().start(), "variable", name);
        e.body_hash = hash(&normalize(&e.signature));
        e.fingerprint = fingerprint(&e, &e.signature);
        e.source_end_byte = variable_end(&masked, key.end());
        entities.push(e);
    }
    for m in METHOD.captures_iter(src) {
        let name = String::from_utf8_lossy(&m[1])
            .split_whitespace()
            .collect::<String>();
        if name.starts_with("module.exports.")
            || name.starts_with("exports.")
            || !seen.insert(("method".into(), name.clone()))
        {
            continue;
        }
        let start = m.get(0).unwrap().start();
        let mut e = first_line(src, start, "method", name);
        if let Some(close) = src[start..]
            .iter()
            .position(|&c| c == b'{')
            .and_then(|i| delimiter(src, start + i, b'{', b'}'))
        {
            e.end_line = line(src, close);
            if e.end_line > e.start_line {
                e.source_end_byte = close + 1
            }
        }
        let end = e.source_end_byte;
        set_block(&mut e, &src[start..end]);
        entities.push(e);
    }
    if let Some((name, m)) = anonymous_default(path, &masked) {
        let kind = if m[2].ends_with(b"{") {
            "class"
        } else {
            "function"
        };
        if seen.insert((kind.into(), name.into())) {
            let whole = m.get(0).unwrap();
            let start = whole.start();
            let mut end = whole.end();
            let mut e = first_line(src, start, kind, name.into());
            if let Some(close) =
                default_body(&masked, end).and_then(|open| delimiter(src, open, b'{', b'}'))
            {
                e.end_line = line(src, close);
                end = close + 1;
            }
            set_block(&mut e, &src[start..end]);
            // Production does not assign byte spans to these synthetic exports.
            e.source_start_byte = 0;
            e.source_end_byte = 0;
            entities.push(e);
        }
    }
    // A function-valued variable is one symbol even if the regex recovers
    // the binding one line above the tree's function.
    let mut spans = HashMap::<String, Vec<_>>::new();
    for e in entities
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "function" | "method"))
    {
        spans
            .entry(e.name.clone())
            .or_default()
            .push(e.start_line.saturating_sub(1)..=e.end_line.max(e.start_line));
    }
    entities.retain(|e| {
        e.kind != "variable"
            || !spans
                .get(&e.name)
                .is_some_and(|ranges| ranges.iter().any(|r| r.contains(&e.start_line)))
    });
    graph_fields(path, src, entities);
}

pattern!(
    CONTAINER,
    r"^@(?:interface|implementation|protocol)\s*([A-Za-z_][A-Za-z0-9_]*)"
);
pattern!(SELECTOR, r"^[^)]*\)\s*([A-Za-z_][A-Za-z0-9_]*)");
pub(super) fn objc_methods(src: &[u8], entities: &mut Vec<Entity>) {
    let mut seen: HashSet<_> = entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.name.clone())
        .collect();
    // A method the declaration walk already read keeps its name.
    let read: HashSet<_> = entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.start_line)
        .collect();
    let mut offset = 0;
    let lines: Vec<_> = src
        .split_inclusive(|&b| b == b'\n')
        .map(|raw| {
            let start = offset;
            offset += raw.len();
            (start, raw)
        })
        .collect();
    let mut owner = String::new();
    for (i, &(offset, raw)) in lines.iter().enumerate() {
        let text = trim(raw);
        if let Some(cap) = CONTAINER.captures(text) {
            owner = String::from_utf8_lossy(&cap[1]).into_owned();
            continue;
        }
        if text == b"@end" {
            owner.clear();
            continue;
        }
        if !text.starts_with(b"- (") && !text.starts_with(b"+ (") || read.contains(&(i + 1)) {
            continue;
        }
        let mut header = Vec::new();
        let mut open = None;
        for &(at, part) in lines[i..].iter().take(40) {
            if !header.is_empty() {
                header.push(b' ')
            }
            header.extend_from_slice(trim(part));
            if let Some(k) = part.iter().position(|&b| matches!(b, b';' | b'{')) {
                if part[k] == b'{' {
                    open = Some(at + k)
                }
                break;
            }
        }
        let Some(open) = open else { continue };
        let Some(selector) = SELECTOR.captures(&header) else {
            continue;
        };
        // Name it by its full selector, as the declaration walk does, when
        // the header parses on its own; otherwise by its first part.
        let head = header.split(|&b| b == b'{').next().unwrap_or_default();
        let mut name = super::objc::header_selector(head)
            .unwrap_or_else(|| String::from_utf8_lossy(&selector[1]).into_owned());
        if !owner.is_empty() {
            name = format!("{owner}.{name}")
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        let close = delimiter(src, open, b'{', b'}');
        let start = offset
            + raw
                .iter()
                .take_while(|&&b| matches!(b, b' ' | b'\t'))
                .count();
        let signature = String::from_utf8_lossy(trim(header.split(|&b| b == b'{').next().unwrap()))
            .into_owned();
        let mut entity = Entity {
            kind: "method".into(),
            name,
            signature,
            start_line: i + 1,
            end_line: close.map_or(i + 1, |p| line(src, p)),
            ..Default::default()
        };
        set_block(&mut entity, &src[start..=close.unwrap_or(open)]);
        entities.push(entity);
    }
}

// Yield one top-level property at a time, including its original
// byte range for resolver evidence. Nested resolver maps and arguments
// can themselves contain commas and quoted braces.
fn object_properties(
    src: &[u8],
    mut start: usize,
    end: usize,
) -> impl Iterator<Item = (usize, &[u8])> {
    let mut i = start;
    std::iter::from_fn(move || {
        let mut depth = 0u32;
        let mut quote = 0;
        while i <= end {
            let c = src[i];
            i += 1;
            if quote != 0 {
                if c == quote {
                    quote = 0
                } else if c == b'\\' {
                    i += 1
                }
                continue;
            }
            if matches!(c, 34 | 39 | 96) {
                quote = c;
                continue;
            }
            if matches!(c, b'{' | b'(' | b'[') {
                depth += 1;
                continue;
            }
            if matches!(c, b'}' | b')' | b']') && i <= end {
                depth = depth.saturating_sub(1);
                continue;
            }
            if i <= end && (depth != 0 || c != b',') {
                continue;
            }
            let raw = &src[start..i - 1];
            let offset = start;
            start = i;
            return Some((offset, raw));
        }
        None
    })
}

fn graph_fields(path: &str, src: &[u8], entities: &mut Vec<Entity>) {
    pattern!(ROOT, r"\b([A-Z][A-Za-z0-9_]*)\s*:\s*\{");
    pattern!(
        EXPORTED,
        r"(?m)\b(?:export\s+)?(?:const|let|var)\s+([A-Z][A-Za-z0-9_]*)\s*(?::\s*[\w$.]+(?:\s*<[^;={}]+>)?\s*)?=\s*\{"
    );
    pattern!(CONTEXT, r"(?i)\b(graphql|resolvers?)\b");
    pattern!(OBJECT, r"\b(?:subscribe|resolve)\s*:");
    pattern!(
        REFERENCE,
        r"^([A-Za-z_$][A-Za-z0-9_$]*)(?:\s*\.\s*[A-Za-z_$][A-Za-z0-9_$]*)*(?:\s*\([^{};]*\))?\s*$"
    );
    pattern!(KEY, r"\b([A-Za-z_$][A-Za-z0-9_$]*)\s*([:(]|$)");
    let base = path.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    let resolver_path =
        base.contains("resolver") || path.split('/').any(|s| s.eq_ignore_ascii_case("resolvers"));
    let relevant = resolver_path || base.contains("schema") || base.contains("graphql");
    if !relevant && !CONTEXT.is_match(src) {
        return;
    }
    // An explicit registration is stronger evidence than the path. It
    // also covers unexported bindings assembled in an application module.
    pattern!(
        REGISTRATIONS,
        r"\bresolvers\s*(?::\s*[\w$.]+(?:\s*<[^;={}]+>)?\s*=\s*|[:=]\s*)\{"
    );
    let mut registered = HashSet::new();
    for m in REGISTRATIONS.find_iter(src) {
        if let Some(end) = delimiter(src, m.end() - 1, b'{', b'}') {
            for (_, pair) in object_properties(src, m.end(), end) {
                let binding = trim(pair.splitn(2, |&b| b == b':').last().unwrap());
                if binding
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
                {
                    registered.insert(binding);
                }
            }
        }
    }
    // Standalone maps can be exported next to arbitrary configuration.
    // For shorthand fields, require a function binding or registration.
    pattern!(
        CALLABLE,
        r"\b(?:function\s+([A-Za-z_$][\w$]*)\s*\(|(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*(?::[^=;{}]+)?=\s*(?:async\s*)?(?:function\b|(?:\([^;{}]*\)|[\w$]+)\s*(?::[^;{}=]+)?=>))"
    );
    let callables: HashSet<_> = CALLABLE
        .captures_iter(src)
        .filter_map(|m| m.get(1).or_else(|| m.get(2)).map(|v| v.as_bytes()))
        .collect();
    // Track local names of value imports. Unregistered shorthand fields
    // need a matching type path, a field or resolver module, or a getter.
    pattern!(
        IMPORT,
        r#"\bimport\s+(?:\{([^{}]+)\}|([\w$]+))\s+from\s*["']([^"']+)["']"#
    );
    pattern!(
        DATA_MODULE,
        r"(?i)(?:^|/)(?:config(?:uration)?|settings|constants|env|flags)(?:[./]|$)"
    );
    pattern!(
        DATA_FIELD,
        r#"(?m)(?:^|,)\s*[\w$]+\s*:\s*(?:['"\x60\d]|(?:true|false|null|undefined|[A-Z][A-Z0-9_]+)\b)"#
    );
    pattern!(
        FIELD_MODULE,
        r"(?i)(?:^|[./])(?:fields?|resolvers?)(?:[./]|$)"
    );
    pattern!(GETTER, r"^(?:get|fetch|resolve|load)[A-Z]");
    let mut imported = HashMap::new();
    for group in IMPORT.captures_iter(src) {
        if DATA_MODULE.is_match(&group[3]) {
            continue;
        }
        let names = group.get(1).or_else(|| group.get(2)).unwrap().as_bytes();
        for item in names.split(|&b| b == b',') {
            let mut words = trim(item)
                .split(|b| b.is_ascii_whitespace())
                .filter(|s| !s.is_empty());
            if let Some(name) = words.next().filter(|s| *s != b"type") {
                imported.insert(
                    words.next_back().unwrap_or(name),
                    FIELD_MODULE.is_match(&group[3]) || GETTER.is_match(name),
                );
            }
        }
    }
    let mut seen = HashSet::new();
    for root in ROOT.captures_iter(src).chain(EXPORTED.captures_iter(src)) {
        let m = root.get(0).unwrap();
        // Standalone type maps can be exported together in a shared resolver
        // file. Require a resolver context and callable-looking fields there.
        let type_map = m.as_bytes().contains(&b'=')
            && !matches!(&root[1], b"Query" | b"Mutation" | b"Subscription");
        let registered_type = registered.contains(&root[1]);
        let matching_type = base
            .split('.')
            .next()
            .is_some_and(|stem| stem.as_bytes().eq_ignore_ascii_case(&root[1]));
        if type_map
            && !registered_type
            && !(resolver_path && (m.as_bytes().starts_with(b"export") || matching_type))
        {
            continue;
        }
        let Some(end) = delimiter(src, m.end() - 1, b'{', b'}') else {
            continue;
        };
        if !relevant
            && !registered_type
            && !CONTEXT.is_match(
                &src[m.start().saturating_sub(300)..end.saturating_add(80).min(src.len())],
            )
        {
            continue;
        }
        let imported_fields = resolver_path && !DATA_FIELD.is_match(&src[m.end()..end]);
        for (offset, raw) in object_properties(src, m.end(), end) {
            let Some(cap) = KEY.captures(raw) else {
                continue;
            };
            let key = cap.get(1).unwrap();
            let field = String::from_utf8_lossy(key.as_bytes());
            let value = trim(&raw[cap.get(0).unwrap().end()..]);
            let eligible = if cap[2].is_empty() {
                // Object shorthand forwards the field's own binding.
                trim(raw) == key.as_bytes()
                    && key.as_bytes()[0].is_ascii_lowercase()
                    && (!type_map
                        || registered_type
                        || callables.contains(key.as_bytes())
                        || (imported_fields
                            && imported
                                .get(key.as_bytes())
                                .is_some_and(|&field| field || matching_type)))
            } else if &cap[2] == b"("
                || value.starts_with(b"function")
                || value.starts_with(b"async function")
            {
                true
            } else if value.starts_with(b"{") {
                OBJECT.is_match(value)
            } else if value.windows(2).take(80).any(|s| s == b"=>") {
                true
            } else {
                REFERENCE.captures(value).is_some_and(|r| {
                    !matches!(&r[1], b"false" | b"null" | b"true" | b"undefined")
                        && (!type_map
                            || !r[1][0].is_ascii_uppercase()
                            || (registered_type
                                && trim(&value[r.get(1).unwrap().end()..]).starts_with(b".")))
                })
            };
            if !eligible {
                continue;
            }
            let type_name = String::from_utf8_lossy(&root[1]);
            let name = format!("{type_name}.{field}");
            if !seen.insert(name.clone()) {
                continue;
            }
            let from = offset + key.start();
            let until = offset + raw.len();
            let mut e = Entity {
                kind: "graphql_resolver".into(),
                name,
                signature: format!("GraphQL resolver {} {field}", type_name.to_lowercase()),
                start_line: line(src, from),
                end_line: line(src, until),
                source_start_byte: from,
                source_end_byte: until,
                ..Default::default()
            };
            set_block(&mut e, &src[from..until]);
            entities.push(e);
        }
    }
}
