//! Production ProfileFast C and C++ parser (internal/sem/parser.go).
//! The scanner operates on bytes, including in files with invalid UTF-8.
//! Preserve the provider's regex semantics and its line-oriented recovery.

#[cfg(not(feature = "standalone"))]
use std::{ptr, slice};

// Ordering matches the provider's lexicographic sort and c_bridge.go's table.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Kind {
    Class,
    Enum,
    Function,
    Struct,
    Type,
    Union,
}

struct Entity {
    kind: Kind,
    name: Vec<u8>,
    start: usize,
    end: usize,
}

#[cfg(not(feature = "standalone"))]
struct Stop {
    handle: usize,
    callback: extern "C" fn(usize) -> i32,
}
#[cfg(not(feature = "standalone"))]
impl Stop {
    fn stopped(&self) -> bool {
        self.handle != 0 && (self.callback)(self.handle) != 0
    }
}

// stripCodeLiteralsAndComments deliberately preserves newlines and skips
// the byte immediately following a block comment, even for adjacent comments.
pub(crate) fn strip(content: &[u8]) -> Vec<u8> {
    strip_code(content, false)
}

// Header classification must also hide a comment or literal immediately
// following a block comment. Keep the existing scanner's offsets elsewhere.
pub(crate) fn header_code(content: &[u8]) -> Vec<u8> {
    strip_code(content, true)
}

// A C++ raw literal ends only at )delimiter", even across newlines.
// The delimiter has at most 16 characters and may be empty.
fn raw_string_len(src: &[u8]) -> Option<usize> {
    let prefix = match src {
        [b'R', b'"', ..] => 2,
        [b'L' | b'u' | b'U', b'R', b'"', ..] => 3,
        [b'u', b'8', b'R', b'"', ..] => 4,
        _ => return None,
    };
    let rest = &src[prefix..];
    let open = rest.iter().take(17).position(|&c| c == b'(')?;
    let delimiter = &rest[..open];
    if delimiter
        .iter()
        .any(|&c| !c.is_ascii_graphic() || matches!(c, b')' | b'\\'))
    {
        return None;
    }
    let body = prefix + open + 1;
    let width = delimiter.len() + 2;
    let close = src[body..]
        .windows(width)
        .position(|w| w[0] == b')' && w[width - 1] == b'"' && &w[1..width - 1] == delimiter);
    // Once a raw literal starts, embedded quotes cannot begin another
    // token. Consume an unterminated body once to keep the scan linear.
    Some(close.map_or(src.len(), |i| body + i + width))
}

fn strip_code(content: &[u8], header: bool) -> Vec<u8> {
    let mut b = content.to_vec();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let mut end = i;
        let token_start =
            || header && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'));
        match b[i] {
            b'R' | b'u' | b'U' | b'L' if token_start() => {
                if let Some(len) = raw_string_len(&b[i..]) {
                    end = i + len;
                    i = end - 1;
                }
            }
            // In headers a digit separator is part of the numeric token.
            // Do not scan across live code to the next apostrophe.
            b'0'..=b'9' if token_start() => {
                while let Some(&next) = b.get(i + 1) {
                    if next.is_ascii_alphanumeric()
                        || next == b'_'
                        || (next == b'\'' && b.get(i + 2).is_some_and(u8::is_ascii_hexdigit))
                    {
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
            quote @ (b'"' | b'\'' | b'`') => {
                let mut j = i + 1;
                while j < b.len() {
                    match b[j] {
                        b'\n' | b'\r' if quote != b'`' => {
                            i = j;
                            break;
                        }
                        b'\\' => j += 1,
                        c if c == quote => {
                            end = j + 1;
                            i = j;
                            break;
                        }
                        _ => {}
                    }
                    j += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < b.len() {
                    if matches!(b[i], b'\r' | b'\n') {
                        // Translation phase 2 splices a continued line before
                        // the preprocessor recognizes the line comment.
                        if !header || b[i - 1] != b'\\' {
                            break;
                        }
                        if b[i] == b'\r' && b.get(i + 1) == Some(&b'\n') {
                            i += 1;
                        }
                    }
                    i += 1;
                }
                end = i;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && &b[i..i + 2] != b"*/" {
                    i += 1;
                }
                if i + 1 < b.len() {
                    i += 2;
                }
                end = i;
                if header {
                    i -= 1;
                }
            }
            _ => {}
        }
        for c in &mut b[start..end] {
            if !matches!(*c, b'\n' | b'\r') {
                *c = b' ';
            }
        }
        i += 1;
    }
    b
}

// Go TrimSpace and Fields use Unicode White_Space. Decode only whitespace
// sequences so invalid byte sequences in a signature pass through verbatim.
fn space(s: &[u8]) -> usize {
    match s {
        [b'\t'..=b'\r' | b' ', ..] => 1,
        [0xc2, 0x85 | 0xa0, ..] => 2,
        [0xe1, 0x9a, 0x80, ..]
        | [0xe2, 0x80, 0x80..=0x8a | 0xa8 | 0xa9 | 0xaf, ..]
        | [0xe2, 0x81, 0x9f, ..]
        | [0xe3, 0x80, 0x80, ..] => 3,
        _ => 0,
    }
}

fn trim(mut s: &[u8]) -> &[u8] {
    while space(s) != 0 {
        s = &s[space(s)..];
    }
    while let Some(&c) = s.last() {
        let n = if c.is_ascii() {
            1
        } else if s.len() >= 2 && s[s.len() - 2] == 0xc2 {
            2
        } else {
            3
        };
        if n > s.len() || space(&s[s.len() - n..]) != n {
            break;
        }
        s = &s[..s.len() - n];
    }
    s
}

fn signature(original: &[u8], e: &Entity) -> Vec<u8> {
    let mut s = trim(original);
    if s.is_empty() {
        let kind: &[u8] = match e.kind {
            Kind::Class => b"class",
            Kind::Enum => b"enum",
            Kind::Function => b"function",
            Kind::Struct => b"struct",
            Kind::Type => b"type",
            Kind::Union => b"union",
        };
        return [kind, b" ", &e.name].concat();
    }
    let mut normalized = Vec::with_capacity(s.len());
    while !s.is_empty() {
        let width = space(s);
        if width == 0 {
            normalized.push(s[0]);
            s = &s[1..];
        } else {
            if normalized.last() != Some(&b' ') {
                normalized.push(b' ');
            }
            s = &s[width..];
        }
    }
    normalized
}

// Go regexp \s is ASCII whitespace excluding vertical tab.
fn ident(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphabetic()
}
fn word(c: u8) -> bool {
    ident(c) || c.is_ascii_digit()
}

fn tagged_type(mut line: &[u8]) -> Option<(Kind, &[u8])> {
    if let Some(after) = line.strip_prefix(b"typedef") {
        line = after.trim_ascii_start();
        if line.len() == after.len() {
            return None;
        }
    }
    let split = line.iter().position(u8::is_ascii_whitespace)?;
    let kind = match &line[..split] {
        b"class" => Kind::Class,
        b"enum" => Kind::Enum,
        b"union" => Kind::Union,
        b"struct" => Kind::Struct,
        _ => return None,
    };
    let tail = line[split..].trim_ascii_start();
    if !ident(*tail.first()?) {
        return None;
    }
    let n = tail.iter().take_while(|&&c| word(c)).count();
    Some((kind, &tail[..n]))
}

// Both name regexes are unanchored on the left. A leading digit in
// '23ident' still permits a match on 'ident'.
fn trailing_name(s: &[u8]) -> Option<&[u8]> {
    let token = s.trim_ascii_end().rsplit(|&c| !word(c)).next()?;
    Some(&token[token.iter().position(|&c| ident(c))?..])
}

fn typedef_name(statement: &[u8]) -> Option<&[u8]> {
    let statement = trim(statement);
    let s = statement
        .strip_suffix(b";")
        .unwrap_or(statement)
        .trim_ascii_end();
    if let Some(before) = s.strip_suffix(b"]") {
        let start = before.iter().rposition(|&c| c == b']').map_or(0, |i| i + 1);
        for (i, &c) in before.iter().enumerate().skip(start) {
            if c != b'[' {
                continue;
            }
            if let Some(name) = trailing_name(&before[..i]) {
                return Some(name);
            }
        }
        None
    } else {
        trailing_name(s)
    }
}

fn function_name(s: &[u8]) -> Option<&[u8]> {
    if s.contains(&b'=') {
        return None;
    }
    // The production regex consumes arbitrary nested parentheses, but
    // excludes ';', '{', '}'. Pick the leftmost possible name and the
    // rightmost closing paren, allowing only identifiers after it.
    let close = s.iter().rposition(|&c| c == b')')?;
    if s[close + 1..]
        .split(u8::is_ascii_whitespace)
        .any(|w| !w.is_empty() && (!ident(w[0]) || !w.iter().all(|&c| word(c))))
    {
        return None;
    }
    let prefix = s[..close]
        .rsplit(|c| matches!(c, b';' | b'{' | b'}'))
        .next()?;
    for (i, &c) in prefix.iter().enumerate() {
        if c != b'(' {
            continue;
        }
        if let Some(name) = trailing_name(&prefix[..i]) {
            if matches!(
                name,
                b"alignof"
                    | b"catch"
                    | b"do"
                    | b"for"
                    | b"if"
                    | b"return"
                    | b"sizeof"
                    | b"switch"
                    | b"typeof"
                    | b"while"
            ) {
                return None;
            }
            return Some(name);
        }
    }
    None
}

fn delta(line: &[u8]) -> i64 {
    line.iter().fold(0, |sum, &c| {
        sum + match c {
            b'{' => 1,
            b'}' => -1,
            _ => 0,
        }
    })
}

fn end_line(lines: &[&[u8]], start: usize, body: bool, stop: &Stop) -> usize {
    let mut depth = 0;
    for (i, &line) in lines.iter().enumerate().skip(start) {
        if stop.stopped() {
            return i + 1;
        }
        depth += delta(line);
        let done = if body {
            i > start
        } else {
            line.contains(&b';') || line.contains(&b'}')
        };
        if done && depth <= 0 {
            return i + 1;
        }
    }
    if body {
        lines.len()
    } else {
        start + 1
    }
}

fn types(lines: &[&[u8]], out: &mut Vec<Entity>, stop: &Stop) {
    let mut depth = 0;
    for (i, &line) in lines.iter().enumerate() {
        if stop.stopped() {
            return;
        }
        let text = trim(line);
        if depth == 0 && !text.is_empty() && !text.starts_with(b"#") {
            // cFamilyTypeLineRe is anchored. At most one tagged declaration
            // and one typedef (a different kind) can be emitted per line.
            if let Some((kind, name)) = tagged_type(text) {
                out.push(Entity {
                    kind,
                    name: name.to_vec(),
                    start: i + 1,
                    end: end_line(lines, i, false, stop),
                });
            }
            // Preserve the Go scan's continue before updating depth.
            if !text.starts_with(b"typedef ") {
                continue;
            }
            let end = end_line(lines, i, false, stop);
            if let Some(name) = typedef_name(&lines[i..end].join(&b' ')) {
                out.push(Entity {
                    kind: Kind::Type,
                    name: name.to_vec(),
                    start: i + 1,
                    end,
                });
            }
        }
        depth = (depth + delta(line)).max(0);
    }
}

fn functions(lines: &[&[u8]], out: &mut Vec<Entity>, stop: &Stop) {
    let mut depth = 0;
    let mut i = 0;
    let mut start = 0;
    let mut pending = Vec::new();
    while i < lines.len() {
        if stop.stopped() {
            return;
        }
        let line = lines[i];
        let text = trim(line);
        if depth != 0 {
            depth = (depth + delta(line)).max(0);
        } else if text.is_empty() || text.starts_with(b"#") {
            pending.clear();
        } else {
            if pending.is_empty() {
                start = i + 1;
            } else {
                pending.push(b' ');
            }
            pending.extend_from_slice(text);
            if line.contains(&b'{') {
                let Some(brace) = pending.iter().position(|&c| c == b'{') else {
                    pending.clear();
                    continue;
                };
                if let Some(name) = function_name(trim(&pending[..brace])) {
                    let end = end_line(lines, i, true, stop);
                    out.push(Entity {
                        kind: Kind::Function,
                        name: name.to_vec(),
                        start,
                        end,
                    });
                    i = end;
                    pending.clear();
                    continue;
                }
                depth += delta(line);
                pending.clear();
            } else if line.contains(&b';') {
                pending.clear();
            }
        }
        i += 1;
    }
}

fn declarations(src: &[u8], stop: &Stop) -> Vec<Entity> {
    let buf = strip(src);
    let lines: Vec<_> = buf.split(|&c| c == b'\n').collect();
    let mut entities = Vec::new();
    types(&lines, &mut entities, stop);
    if !stop.stopped() {
        functions(&lines, &mut entities, stop);
        entities
            .sort_unstable_by(|a, b| (a.start, a.kind, &a.name).cmp(&(b.start, b.kind, &b.name)));
    }
    entities
}

#[cfg(not(feature = "standalone"))]
fn parse(src: &[u8], stop: &Stop) -> Vec<u8> {
    let entities = declarations(src, stop);
    let originals: Vec<_> = src.split(|&c| c == b'\n').collect();
    if entities.is_empty() {
        return Vec::new();
    }
    // One allocation crosses the FFI boundary. The provider caps individual
    // files well below the 32-bit line count and string length limits.
    let mut data = Vec::new();
    data.extend_from_slice(&(entities.len() as u32).to_le_bytes());
    for e in entities {
        for field in [e.kind as u32, e.start as u32, e.end as u32] {
            data.extend_from_slice(&field.to_le_bytes());
        }
        let sig = signature(originals[e.start - 1], &e);
        for field in [e.name, sig] {
            data.extend_from_slice(&(field.len() as u32).to_le_bytes());
            data.extend_from_slice(&field);
        }
    }
    data
}

// SAFETY: Go keeps the input string and stop handle alive for the call.
// Only the byte buffer owned by Rust survives the call.
#[cfg(not(feature = "standalone"))]
#[unsafe(no_mangle)]
unsafe extern "C" fn rust_parse_c(
    src: *const u8,
    size: usize,
    handle: usize,
    callback: extern "C" fn(usize) -> i32,
    written: *mut usize,
) -> *mut u8 {
    let input = if size == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(src, size) }
    };
    let data = parse(input, &Stop { handle, callback }).into_boxed_slice();
    unsafe {
        *written = data.len();
    }
    if data.is_empty() {
        ptr::null_mut()
    } else {
        Box::into_raw(data).cast()
    }
}

// SAFETY: The bridge releases each nonempty result exactly once with the
// length returned by rust_parse_c.
#[cfg(not(feature = "standalone"))]
#[unsafe(no_mangle)]
unsafe extern "C" fn rust_free_c(p: *mut u8, size: usize) {
    unsafe {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(p, size)));
    }
}

// The standalone binary consumes the native rows directly. It shares the
// scanner with the overlay but does not encode or decode bridge messages.
#[cfg(feature = "standalone")]
pub fn extract(src: &[u8]) -> Vec<crate::model::Entity> {
    // Attributes are not declarations: blank them so neither an attribute
    // name nor its argument is read as a declared name.
    // Strings and comments are stripped first, so a "[[" in a literal
    // cannot open an attribute span.
    let entities = declarations(&blank_attributes(&strip(src)), &Stop);
    let originals: Vec<_> = src.split(|&c| c == b'\n').collect();
    entities
        .into_iter()
        .map(|e| {
            let sig = signature(originals[e.start - 1], &e);
            crate::model::Entity {
                kind: ["class", "enum", "function", "struct", "type", "union"][e.kind as usize]
                    .into(),
                name: String::from_utf8_lossy(&e.name).into_owned(),
                start_line: e.start,
                end_line: e.end,
                signature: String::from_utf8_lossy(&sig).into_owned(),
                ..Default::default()
            }
        })
        .collect()
}

/// Remove `__attribute__((...))`, `__declspec(...)`, `alignas(...)` and C++
/// `[[...]]` with balanced brackets, with the blanks that follow them, so a
/// declaration keeps its column. Line breaks stay, so line numbers do too;
/// signatures are still read from the original text.
#[cfg(feature = "standalone")]
fn blank_attributes(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        let rest = &src[i..];
        let open = [
            (&b"__attribute__"[..], b'(', b')'),
            (b"__declspec", b'(', b')'),
            (b"_Alignas", b'(', b')'),
            (b"alignas", b'(', b')'),
            (b"", b'[', b']'),
        ]
        .into_iter()
        .find(|(word, left, _)| {
            rest.starts_with(word) && (!word.is_empty() || rest.starts_with(&[*left, *left]))
        });
        let word = i == 0 || !(src[i - 1].is_ascii_alphanumeric() || src[i - 1] == b'_');
        let span = open.filter(|_| word).and_then(|(name, left, right)| {
            let mut j = i + name.len();
            while src.get(j).is_some_and(|b| *b == b' ' || *b == b'\t') {
                j += 1;
            }
            if src.get(j) != Some(&left) {
                return None;
            }
            // An attribute never spans a statement or a block, and a span is
            // short: stopping there keeps the scan linear in the file size.
            let mut depth = 0;
            for (k, &b) in src.iter().enumerate().skip(j).take(4096) {
                if matches!(b, b';' | b'{' | b'}') {
                    return None;
                }
                if b == left {
                    depth += 1;
                } else if b == right {
                    depth -= 1;
                    if depth == 0 {
                        return Some(k + 1);
                    }
                }
            }
            None
        });
        let Some(mut end) = span else {
            out.push(src[i]);
            i += 1;
            continue;
        };
        out.extend(src[i..end].iter().filter(|&&b| b == b'\n'));
        while src.get(end).is_some_and(|b| *b == b' ' || *b == b'\t') {
            end += 1;
        }
        i = end;
    }
    out
}

#[cfg(feature = "standalone")]
struct Stop;

#[cfg(feature = "standalone")]
impl Stop {
    fn stopped(&self) -> bool {
        false
    }
}
