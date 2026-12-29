//! Position-preserving parser input rewrites. All extraction still uses the
//! original bytes, so each match must preserve offsets and line endings.
use super::Node;
use regex::bytes::Regex;
use std::sync::LazyLock;

macro_rules! pattern {
    ($id:ident, $pat:literal) => {
        static $id: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!("(?-u)", $pat)).unwrap());
    };
}
pattern!(
    BARE_IMPORT,
    r#"(import\([ \t]*(?:"[^"\n]*"|'[^'\n]*')[ \t]*\))[ \t]*[.\[]"#
);
pattern!(
    TYPE_IMPORT,
    r#"typeof[ \t\r\n]+import\([ \t\r\n]*(?:"(?:\\[^\r\n]|[^"\\\r\n])*"|'(?:\\[^\r\n]|[^'\\\r\n])*')[ \t\r\n]*\)"#
);
pattern!(UNIQUE, r"<[ \t]*(unique)[ \t]*[.\[),;]");
pattern!(EXPORT, r"(?m)^(\s*export\s+)(type)(\s+\*)");
pattern!(KEYWORD, r"^(\s*)in((?:_[A-Za-z0-9_]*)?\??\s*:)");
pattern!(ACCESSOR, r"(\bstatic\s+accesso)r(\s*\()");
pattern!(
    REFERENCE,
    r"^&(#([xX][0-9a-fA-F]{1,6}|[0-9]{1,5})|[A-Za-z]{1,30});"
);

/// How a grammar that rejects some identifier characters must see them.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Names {
    /// OCaml accepts no letter outside ASCII: ASCII letters of the same width.
    Ascii,
    /// SQL, Elixir and Kotlin accept Latin-1 and Latin Extended-A letters:
    /// other characters become `é` (or `É`) and ASCII filler, so a masked
    /// name still holds a non-ASCII letter and cannot form an ASCII token.
    Latin,
    /// SQL is masked as Latin, except dollar-quoted strings, tags included:
    /// `$ж$` must not become another string's `$é$`.
    Sql,
    /// Haskell layout and Scala 3 indentation measure columns in characters:
    /// one letter those grammars accept, of the same UTF-8 width and case.
    Columns,
    /// Ruby accepts every lowercase name but reads constants from ASCII
    /// capitals: only a capital that starts a word is replaced.
    Constants,
}

/// The mask a grammar needs, or None when it accepts every identifier.
pub(super) fn names_for(lang: super::Language) -> Option<Names> {
    use super::Language::*;
    match lang {
        OCaml => Some(Names::Ascii),
        Sql => Some(Names::Sql),
        Elixir | Kotlin => Some(Names::Latin),
        Haskell | Scala => Some(Names::Columns),
        Ruby => Some(Names::Constants),
        _ => None,
    }
}

// Replace the identifier characters a pinned grammar rejects with characters
// it accepts, of the same UTF-8 width, so the tree keeps every name and every
// byte offset; extraction reads the original. A character literal (`'é'`,
// Ruby and Elixir `?é`) holds exactly one character, so it is left alone.
pub(super) fn identifiers(src: &mut [u8], names: Names) {
    // Bodies come in source order, so one advancing index finds the next.
    let protected = literal_bodies(src, names);
    let mut next = 0;
    let mut i = 0;
    while i < src.len() {
        if src[i].is_ascii() {
            i += 1;
            continue;
        }
        while protected.get(next).is_some_and(|r| r.end <= i) {
            next += 1;
        }
        if let Some(r) = protected.get(next).filter(|r| r.contains(&i)) {
            i = r.end;
            continue;
        }
        let len = match src[i] {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => 1,
        };
        let c = src
            .get(i..i + len)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| text.chars().next());
        let Some(c) = c.filter(|&c| unicode_ident::is_xid_continue(c)) else {
            i += 1;
            continue;
        };
        let before = i.checked_sub(1).map(|j| src[j]);
        let after = src.get(i + len).copied();
        let word = |b: Option<u8>| {
            b.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii())
        };
        let quoted = before == Some(b'\'') && after == Some(b'\'');
        let question =
            before == Some(b'?') && !word(i.checked_sub(2).map(|j| src[j])) && !word(after);
        let upper = c.is_uppercase();
        let accepted = match names {
            Names::Ascii => false,
            Names::Latin | Names::Sql => ('\u{c0}'..='\u{17f}').contains(&c),
            Names::Columns => false,
            Names::Constants => !upper || word(before),
        };
        if quoted || question || accepted {
            i += len;
            continue;
        }
        let span = &mut src[i..i + len];
        match names {
            Names::Ascii => {
                span[0] = if upper { b'X' } else { b'x' };
                span[1..].fill(b'x');
            }
            Names::Latin | Names::Sql => {
                (if upper { '\u{c9}' } else { '\u{e9}' }).encode_utf8(span);
                span[2..].fill(b'x');
            }
            Names::Columns => {
                let letter = match (len, upper) {
                    (2, false) => '\u{e9}',
                    (2, true) => '\u{c9}',
                    (3, false) => '\u{ff41}',
                    (3, true) => '\u{ff21}',
                    (_, false) => '\u{10428}',
                    (_, true) => '\u{10400}',
                };
                letter.encode_utf8(span);
            }
            Names::Constants => {
                span[0] = b'X';
                if len >= 3 {
                    '\u{e9}'.encode_utf8(&mut span[1..]);
                    span[3..].fill(b'x');
                } else {
                    span[1] = b'x';
                }
            }
        }
        i += len;
    }
}

// Literal bodies that end at a word: Ruby heredocs end at a line holding
// their terminator, and OCaml quoted strings `{id|...|id}` at `|id}`. A stand-in
// of ASCII letters inside such a body could spell that word, so bodies are
// never masked. Other masked grammars keep a non-ASCII letter in every
// stand-in, which no such terminator can contain. A Ruby `<<` right after a
// name, digit or closing bracket is a shift or append, and an opener whose
// terminator never comes protects nothing. Bodies are returned in order.
fn literal_bodies(src: &[u8], names: Names) -> Vec<std::ops::Range<usize>> {
    static HEREDOC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<<([~-]?)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|`([^`\r\n]+)`|([A-Za-z_]\w*))"#)
            .unwrap()
    });
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([a-z_]*)\|").unwrap());
    let mut bodies = Vec::new();
    match names {
        Names::Constants => {
            // Openers on one line take their bodies in order from the next.
            let mut pending: std::collections::VecDeque<(bool, &[u8])> = Default::default();
            let mut start = 0;
            let mut body = None;
            for line in src.split_inclusive(|&b| b == b'\n') {
                let end = start + line.len();
                let text = line.strip_suffix(b"\n").unwrap_or(line);
                let text = text.strip_suffix(b"\r").unwrap_or(text);
                if let Some(&(indented, word)) = pending.front() {
                    let body_start = *body.get_or_insert(start);
                    let candidate = if indented { text.trim_ascii() } else { text };
                    if candidate == word {
                        bodies.push(body_start..start);
                        pending.pop_front();
                        body = None;
                    }
                } else {
                    for cap in HEREDOC.captures_iter(text) {
                        let at = cap.get(0).unwrap().start();
                        let operand = at.checked_sub(1).map(|j| text[j]).is_some_and(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'_' | b')' | b']' | b'}')
                        });
                        if operand {
                            continue;
                        }
                        let word = (2..=5).find_map(|g| cap.get(g)).unwrap().as_bytes();
                        pending.push_back((!cap[1].is_empty(), word));
                    }
                }
                start = end;
            }
        }
        Names::Ascii => {
            let mut at = 0;
            while let Some(cap) = QUOTED.captures_at(src, at) {
                let open = cap.get(0).unwrap();
                let close = [b"|", cap.get(1).unwrap().as_bytes(), b"}"].concat();
                let Some(p) = src[open.end()..]
                    .windows(close.len())
                    .position(|w| w == close.as_slice())
                else {
                    break;
                };
                bodies.push(open.end()..open.end() + p);
                at = open.end() + p + close.len();
            }
        }
        Names::Sql => bodies = sql_dollar_quotes(src),
        Names::Latin | Names::Columns => {}
    }
    bodies
}

// PostgreSQL dollar quotes, `$tag$ ... $tag$`, found by a small lexer that
// steps over ordinary strings, quoted identifiers and comments, so `'$x$'`
// opens nothing. A tag follows identifier rules (no leading digit, no
// punctuation), so `$1,$2` is two parameters, and a `$` that continues a
// name (`a$b`) opens nothing. An opener without a closing tag is skipped.
fn sql_dollar_quotes(src: &[u8]) -> Vec<std::ops::Range<usize>> {
    let tag_byte = |b: u8, first: bool| {
        b == b'_' || !b.is_ascii() || b.is_ascii_alphabetic() || !first && b.is_ascii_digit()
    };
    let skip_to = |from: usize, end: &[u8]| {
        src[from..]
            .windows(end.len())
            .position(|w| w == end)
            .map_or(src.len(), |p| from + p + end.len())
    };
    // Every tag-shaped `$tag$` by tag, in order, found in one pass, so each
    // opener finds its closer by binary search and the walk stays linear.
    let mut occurrences: std::collections::HashMap<&[u8], Vec<usize>> = Default::default();
    let mut k = 0;
    while k < src.len() {
        if src[k] == b'$' {
            let mut j = k + 1;
            while j < src.len() && tag_byte(src[j], j == k + 1) {
                j += 1;
            }
            if src.get(j) == Some(&b'$') {
                occurrences.entry(&src[k..=j]).or_default().push(k);
                k = j;
                continue;
            }
        }
        k += 1;
    }
    let mut bodies = Vec::new();
    let mut i = 0;
    while i < src.len() {
        match src[i] {
            quote @ (b'\'' | b'"') => {
                // A doubled quote stays inside the literal.
                let mut j = i + 1;
                while j < src.len() {
                    if src[j] == quote {
                        if src.get(j + 1) == Some(&quote) {
                            j += 2;
                            continue;
                        }
                        break;
                    }
                    j += 1;
                }
                i = j + 1;
            }
            b'-' if src.get(i + 1) == Some(&b'-') => i = skip_to(i, b"\n"),
            b'/' if src.get(i + 1) == Some(&b'*') => i = skip_to(i + 2, b"*/"),
            b'$' if !i
                .checked_sub(1)
                .is_some_and(|j| tag_byte(src[j], false) || src[j] == b'$') =>
            {
                let mut j = i + 1;
                while j < src.len() && tag_byte(src[j], j == i + 1) {
                    j += 1;
                }
                if src.get(j) != Some(&b'$') {
                    i += 1;
                    continue;
                }
                let tag = &src[i..=j];
                let after = occurrences.get(tag).and_then(|starts| {
                    let next = starts.partition_point(|&s| s <= j);
                    starts.get(next).copied()
                });
                match after {
                    Some(close) => {
                        let end = close + tag.len();
                        bodies.push(i..end);
                        i = end;
                    }
                    None => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    bodies
}

pub(super) fn dart(input: &[u8]) -> Vec<u8> {
    // The pinned Dart grammar knows "abstract class", but newer class
    // modifiers (which can be stacked) require a position-preserving mask.
    pattern!(
        MODIFIERS,
        r"\b((?:(?:final|base|interface|sealed|mixin)\s+)+)class\b"
    );
    let mut out = input.to_vec();
    for cap in MODIFIERS.captures_iter(input) {
        blank(&mut out[cap.get(1).unwrap().range()]);
    }
    out
}

// Project Dart 3 declarations and patterns onto constructs understood by
// the pinned grammar. Called only after a syntax error. Keep expressions
// in the parser input so malformed right-hand sides still produce errors.
pub(super) fn dart_patterns(out: &mut [u8]) {
    pattern!(
        EXTENSION,
        r"\b(extension\s+type)\s+\w+(?:<[^;{}()]+>)?(\s*(?:\.\w+)?\(\s*[\w.<>?, ]+\s+\w+\s*\))\s*(?:implements\s+[\w.<>?, ]+)?\{"
    );
    // Match complete fields before erasing a record type. A comma inside
    // generic type arguments is not a separator between record fields.
    static RECORD_TYPE: LazyLock<Regex> = LazyLock::new(|| {
        let ident = r"[A-Za-z_$][\w$]*";
        let ty = format!(r"{ident}(?:\.{ident})*");
        let arg = format!(r"{ty}\??");
        let field = format!(r"{ty}(?:<\s*{arg}(?:\s*,\s*{arg})*\s*>)?\??");
        let named = format!(r"{field}\s+{ident}");
        let pos = format!(r"{field}(?:\s+{ident})?");
        let positional = format!(r"{pos}\s*,\s*(?:{pos}(?:\s*,\s*{pos})*\s*,?)?");
        let names = format!(r"\{{\s*{named}(?:\s*,\s*{named})*\s*,?\s*\}}");
        Regex::new(&format!(
            r"(?-u)(\(\s*(?:{positional}|{names})\s*\))\s+{ident}\s*[(,)=]"
        ))
        .unwrap()
    });
    pattern!(
        BIND,
        r"\b(?:var|final)\s+(\(\s*:?\s*[A-Za-z_$][\w$]*\s*(?:,\s*:?\s*[A-Za-z_$][\w$]*\s*)+,?\s*\)|\[\s*[A-Za-z_$][\w$]*\s*(?:,\s*[A-Za-z_$][\w$]*\s*)*,?\s*\])\s*="
    );
    pattern!(
        IF_CASE,
        r"\bif\s*\(\s*[\w$.]+\s+(case\s+(?:\[[\w.,: ]+\]|\w*\([\w.,: ]+\)|\w+\s+\w+))\s*\)"
    );
    pattern!(RECORD, r"(?:=>|=|\breturn)\s*(\()([^;{}()]*,[^;{}()]*)(\))");
    pattern!(LABEL, r"(?:^|,)\s*(\w+\s*:)");
    pattern!(SWITCH, r"\bswitch\s*\(\s*[\w$.]+\s*\)\s*\{([^;{}]+)\}");
    pattern!(
        ARM,
        r"^\s*((?:[\w.<>? ]+|\w*\([\w.,: ]+\)|\[[\w.,: ]+\])\s*=>)"
    );
    pattern!(
        CASE,
        r"\bcase\s+(\w*\([\w.,: ]+\)|\[[\w.,: ]+\]|\w+\s+\w+)\s*:"
    );
    pattern!(
        PATTERN_FIELD,
        r"^\s*(?:\w*:\s*)?(?:(?:var|final|int|double|num|String|bool|Object|[A-Z][\w.]*)\s+)?[\w$]+\s*$"
    );
    pattern!(
        BARE_PATTERN,
        r"^\s*(?:[a-zA-Z_$]\w*(?:\.\w+)*(?:<\w+>)?\??(?:\s+[a-zA-Z_$]\w*)?|\d+(?:\.\d+)?)\s*$"
    );
    let fields_valid = |value: &[u8]| {
        let Some(open) = value.iter().position(|&b| matches!(b, b'(' | b'[')) else {
            // Bare switch arms and if-case patterns have no inner list
            // to check. Do not erase runs of unrelated identifiers.
            return PATTERN_FIELD.is_match(value) || BARE_PATTERN.is_match(value);
        };
        let fields = value[open + 1..value.len() - 1].trim_ascii();
        fields
            .strip_suffix(b",")
            .unwrap_or(fields)
            .split(|&b| b == b',')
            .all(|field| PATTERN_FIELD.is_match(field))
    };
    let code = crate::c::strip(out);
    for c in EXTENSION.captures_iter(&code) {
        let span = &mut out[c.get(1).unwrap().range()];
        blank(span);
        span[..5].copy_from_slice(b"class");
        blank(&mut out[c.get(2).unwrap().range()]);
    }
    for (pat, keep_name, check_fields) in [
        (&*RECORD_TYPE, true, false),
        (&BIND, true, false),
        (&IF_CASE, false, true),
        (&CASE, true, true),
    ] {
        for c in pat.captures_iter(&code) {
            if check_fields
                && !fields_valid(
                    if c[1].starts_with(b"case") && c[1].get(4).is_some_and(u8::is_ascii_whitespace)
                    {
                        c[1][4..].trim_ascii()
                    } else {
                        &c[1]
                    },
                )
            {
                continue;
            }
            let span = &mut out[c.get(1).unwrap().range()];
            blank(span);
            if keep_name {
                span[0] = b'T';
            }
        }
    }
    for c in RECORD.captures_iter(&code) {
        out[c.get(1).unwrap().start()] = b'[';
        out[c.get(3).unwrap().start()] = b']';
        let fields = &mut out[c.get(2).unwrap().range()];
        for label in LABEL.captures_iter(&c[2]) {
            blank(&mut fields[label.get(1).unwrap().range()]);
        }
    }
    for c in SWITCH.captures_iter(&code) {
        // A top-level comma begins a new arm. Keep commas inside
        // destructuring patterns, function arguments and lists intact.
        let mut headers = Vec::new();
        let mut depth = 0usize;
        let fields = c[1].trim_ascii_end();
        let mut offset = 0;
        let valid = fields
            .strip_suffix(b",")
            .unwrap_or(fields)
            .split(|b| {
                match b {
                    b'(' | b'[' => depth += 1,
                    b')' | b']' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                depth == 0 && *b == b','
            })
            .all(|arm| {
                let Some(header) = ARM.captures(arm).and_then(|m| m.get(1)) else {
                    return false;
                };
                if !fields_valid(header.as_bytes().strip_suffix(b"=>").unwrap().trim_ascii()) {
                    return false;
                }
                headers.push(offset + header.start()..offset + header.end());
                offset += arm.len() + 1;
                true
            });
        if !valid {
            continue;
        }
        let start = c.get(0).unwrap().start();
        let body = c.get(1).unwrap();
        blank(&mut out[start..body.start()]);
        out[start] = b'[';
        out[body.end()] = b']';
        for header in headers {
            blank(&mut out[body.range()][header]);
        }
    }
}

pub(super) fn typescript(input: &[u8], tsx: bool) -> Vec<u8> {
    typescript_source(input, tsx, false)
}

pub(super) fn typescript_source(input: &[u8], tsx: bool, keep_generics: bool) -> Vec<u8> {
    let mut masked = input.to_vec();
    for m in BARE_IMPORT.captures_iter(input) {
        masked[m.get(1).unwrap().range()].fill(b'_');
    }
    for m in UNIQUE.captures_iter(input) {
        masked[m.get(1).unwrap().end() - 1] = b'E';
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
        .map(|m| m.get(2).unwrap().range())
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
            let t = super::trim(line);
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
            let pos = m.get(1).unwrap().end();
            line[pos + 1] = b'i';
        }
        if tsx {
            continue;
        }
        if line.windows(8).any(|s| s == b"accessor") {
            let positions: Vec<_> = ACCESSOR
                .captures_iter(line)
                .map(|m| m.get(1).unwrap().end())
                .collect();
            for pos in positions {
                line[pos] = b'R';
            }
        }
        let t = super::trim(line);
        if !keep_generics && (t == b"<" || (t.starts_with(b"<") && t.ends_with(b"("))) {
            generic = true;
            line.fill(b' ');
        }
    }
    masked
}

fn ends(t: &[u8], ret: bool) -> bool {
    if ret && t == b">" {
        return true;
    }
    if t.ends_with(b"<") || t.ends_with(b",") {
        return false;
    }
    t.starts_with(b"):") && !t.ends_with(b"(") || t.starts_with(b") =>")
}

pub(super) fn jsx(root: Node, src: &mut [u8]) -> bool {
    if !src.contains(&b'&') {
        return false;
    }
    let mut stack = vec![(root, 0)];
    let mut changed = false;
    let mut scanned = vec![false; src.len()];
    while let Some((parent, depth)) = stack.pop() {
        if depth >= super::LIMIT {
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

pattern!(COMMAND, r"\$\{[A-Za-z_][A-Za-z0-9_]*:\+[^}\n;]+;[^}\n]*\}");
pattern!(
    SUBSTRING,
    r"\$\{[A-Za-z_][A-Za-z0-9_]*:[ \t]*[^-=+?}\n][^}\n]*\}"
);
pattern!(VARIABLE, r"\$[A-Za-z_][A-Za-z0-9_]*");
pattern!(SPLICE, r#"\[ [^\]\[\n]+ ("\$@") \]"#);
pattern!(DUPLEX, r"[0-9]<>");
pattern!(BASE, r"\b([0-9]+#)[0-9a-zA-Z_$]");
pattern!(
    GLOB,
    r"\$\{(?:\([^}\n]*\))?[@A-Za-z_][^}\n]*:#\([^}\n]*\)\}"
);
pattern!(NESTED, r"\$\{#[^}\n]*\$\{[^}\n]+\}[^}\n]*\}");
pattern!(HEREDOC, r#"<<-?['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?\|"#);

fn pad(span: &mut [u8], replacement: &[u8]) {
    let len = span.len().min(replacement.len());
    span[..len].copy_from_slice(&replacement[..len]);
    span[len..].fill(b' ');
}

fn replace(src: &mut [u8], re: &Regex, rep: &[u8]) {
    let positions: Vec<_> = re.find_iter(src).map(|m| m.range()).collect();
    for pos in positions {
        pad(&mut src[pos], rep)
    }
}

pub(super) fn bash(input: &[u8]) -> Vec<u8> {
    let mut src = input.to_vec();
    replace(&mut src, &COMMAND, b"\"\"");
    let mut offsets = Vec::new();
    for m in SUBSTRING.find_iter(&src) {
        let start = m.start() + m.as_bytes().iter().position(|&b| b == b':').unwrap() + 1;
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
            let prev = super::trim(&src[m.get(0)?.start()..m.get(1)?.start()]);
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
        .map(|m| m.get(1).unwrap().range())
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
            if super::trim(text) == skip {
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
            let paren = super::trim(text).starts_with(b"(");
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

pattern!(CFG_HINT, r"\bcfg_[A-Za-z0-9_]*\s*!\s*\{");
pattern!(CFG_NAME, r"^cfg_[A-Za-z0-9_]*$");
pattern!(CFG_IF, r"^\s*if\b");

fn first_token(src: &[u8]) -> usize {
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

fn blank(src: &mut [u8]) {
    for b in src {
        if !matches!(*b, b'\n' | b'\r') {
            *b = b' '
        }
    }
}

fn unwrap_macro(n: Node, src: &mut [u8]) -> bool {
    let Some(name) = n.field(b"macro") else {
        return false;
    };
    let name = name
        .text(src)
        .rsplit(|&b| b == b':')
        .next()
        .unwrap_or_default();
    if !CFG_NAME.is_match(name) {
        return false;
    }
    let Some(body) = n
        .children()
        .into_iter()
        .rev()
        .find(|c| c.ty() == b"token_tree")
    else {
        return false;
    };
    if body.end() <= body.start() + 1 || src[body.start()] != b'{' {
        return false;
    }
    let mut pos = n.start();
    if CFG_IF.is_match(&src[body.start() + 1..body.end() - 1]) {
        for branch in body.children() {
            if branch.ty() == b"token_tree"
                && branch.end() > branch.start() + 1
                && src[branch.start()] == b'{'
            {
                blank(&mut src[pos..branch.start() + 1]);
                pos = branch.end() - 1;
            }
        }
    } else {
        blank(&mut src[pos..body.start() + 1]);
        pos = body.end() - 1;
    }
    blank(&mut src[pos..n.end()]);
    true
}

pub(super) fn rust(input: &[u8]) -> Vec<u8> {
    let mut src = input.to_vec();
    let i = first_token(input);
    if input[i..].starts_with(b"#!") {
        let start = i + 2;
        let gap = input[start..]
            .iter()
            .take_while(|c| c.is_ascii_whitespace())
            .count();
        if input.get(start + gap) == Some(&b'[') && input[start..start + gap].contains(&b'\n') {
            src[i..start + gap].rotate_left(2);
        }
    }
    if !CFG_HINT.is_match(input) {
        return src;
    }
    let mut parser = super::Parser::new(unsafe { super::tree_sitter_rust() });
    for _ in 0..8 {
        let Some(tree) = parser.parse(&src) else {
            break;
        };
        let root = unsafe { super::ts_tree_root_node(tree.0) };
        let mut stack = vec![(root, 0)];
        let mut changed = false;
        while let Some((n, depth)) = stack.pop() {
            if depth >= super::LIMIT {
                continue;
            }
            let item_position = matches!(n.ty(), b"source_file" | b"declaration_list");
            for child in n.children() {
                if item_position
                    && child.ty() == b"macro_invocation"
                    && unwrap_macro(child, &mut src)
                {
                    changed = true
                } else {
                    stack.push((child, depth + 1))
                }
            }
        }
        if !changed {
            break;
        }
    }
    src
}

pattern!(
    OBJC_AUDIT,
    r"^NS_(?:ASSUME_NONNULL_(?:BEGIN|END)|HEADER_AUDIT_(?:BEGIN|END)\s*\([^)]*\))$"
);
pub(super) fn objc(input: &[u8]) -> Vec<u8> {
    let mut src = input.to_vec();
    for line in src.split_mut(|&b| b == b'\n') {
        if OBJC_AUDIT.is_match(super::trim(line)) {
            blank(line)
        }
    }
    src
}

pub(super) fn csharp(src: &[u8]) -> Vec<u8> {
    pattern!(PRE, r"(?m)^[ \t]*#[^\n]*");
    pattern!(CAST, r"\*+\(\s*[A-Za-z_@][\w<>,.\s]*?\*+\s*\)");
    pattern!(ASYNC, r"[(,]\s*(async)\s*[,)]");
    pattern!(DICT, r"\{\s*\[[^\]\n]+\]\s*=\s*[^{}\n]+\}");
    let mut out = src.to_vec();
    if out.starts_with(&[0xef, 0xbb, 0xbf]) {
        out[..3].fill(b' ')
    }
    for cap in CAST.find_iter(src) {
        for c in &mut out[cap.range()] {
            if *c == b'*' {
                *c = b' '
            }
        }
    }
    for cap in ASYNC.captures_iter(src) {
        out[cap.get(1).unwrap().range()].copy_from_slice(b"arg__");
    }
    replace(&mut out, &DICT, b"{}");
    replace(&mut out, &PRE, b"");
    // The pinned grammar otherwise treats an extension block as a
    // constructor and its members as local declarations.
    pattern!(
        EXTENSION,
        r"(?:^|[{};])\s*(extension(?:\s*<[^;{}()]+>)?\s*\(\s*[\w@.<>?,\[\]]+(?:\s+\w+)*\s*\)\s*(?:where\s+[^;{}]+)?)\{"
    );
    if src.windows(9).any(|w| w == b"extension") {
        // A constructor of a type literally named extension has the
        // same spelling. Track the immediate containing declaration.
        pattern!(
            NAMED_EXTENSION,
            r"\b(?:class|struct|record)\s+@?extension\b[^;{}]*\{"
        );
        let code = crate::c::strip(src);
        let mut declarations = NAMED_EXTENSION
            .find_iter(&code)
            .map(|m| m.end() - 1)
            .peekable();
        let mut stack = Vec::new();
        let mut at = 0;
        for cap in EXTENSION.captures_iter(&code) {
            while at < cap.get(1).unwrap().start() {
                match code[at] {
                    b'{' => stack.push(declarations.next_if_eq(&at).is_some()),
                    b'}' => {
                        stack.pop();
                    }
                    _ => {}
                }
                at += 1;
            }
            if stack.last() == Some(&true) {
                continue;
            }
            let header = &mut out[cap.get(1).unwrap().range()];
            blank(header);
            header[..7].copy_from_slice(b"class X");
        }
    }
    out
}
pub(super) fn java(src: &[u8]) -> Vec<u8> {
    pattern!(MODULE, r"(?m)^\s*import\s+(module)\s+");
    pattern!(
        ANNOTATION,
        r"@[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*\s*\.\.\."
    );
    let mut out = src.to_vec();
    for cap in MODULE.captures_iter(src) {
        out[cap.get(1).unwrap().range()].fill(b' ')
    }
    for m in ANNOTATION.find_iter(src) {
        out[m.start()..m.end() - 3].fill(b' ')
    }
    out
}
pub(super) fn zsh(src: &[u8]) -> Vec<u8> {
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
pub(super) fn ocaml_interface(src: &[u8]) -> Vec<u8> {
    pattern!(VAL, r"^(\s*)val\s+(\([^)\n]*\)|[A-Za-z_][\w']*)\b");
    let mut out = src.to_vec();
    let mut continuation = false;
    let mut depth = 0usize;
    for line in out.split_mut(|&b| b == b'\n') {
        let t = line.trim_ascii();
        if continuation && (t.starts_with(b":") || t.starts_with(b"->") || t.starts_with(b"*")) {
            line.fill(b' ');
            continue;
        }
        continuation = false;
        if depth == 0 {
            if let Some(cap) = VAL.captures(line) {
                let replacement = [&cap[1], b"let ", &cap[2], b" = ()"].concat();
                pad(line, &replacement);
                continuation = true;
                continue;
            }
        }
        for word in t.split(|c| c.is_ascii_whitespace()) {
            match word {
                b"sig" => depth += 1,
                b"end" => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    out
}
pub(super) fn swift(src: &[u8]) -> Vec<u8> {
    pattern!(THROWS, r"throws\([A-Za-z_][A-Za-z0-9_.<>]*\)");
    pattern!(
        WRAPPER,
        r"(?m)^([ \t]*@[A-Za-z_][A-Za-z0-9_]*(?:\([^)]*\))?[ \t]+)(?:var|let)\s+"
    );
    pattern!(FOR, r"(?m)^(\s*)for try await (\w+) in try ([^\n{]+)\{");
    pattern!(MULTI, r#"(?s)""".*?""""#);
    let mut out = src.to_vec();
    replace(&mut out, &THROWS, b"throws");
    for c in WRAPPER.captures_iter(src) {
        out[c.get(1).unwrap().range()].fill(b' ')
    }
    for c in FOR.captures_iter(src) {
        let replacement = [&c[1], b"for ", &c[2], b" in ", &c[3], b"{"].concat();
        pad(&mut out[c.get(0).unwrap().range()], &replacement)
    }
    for m in MULTI.find_iter(src) {
        blank(&mut out[m.range()]);
        out[m.start()..m.start() + 2].fill(b'"')
    }
    out
}
pub(super) fn kotlin(src: &[u8], script: bool) -> Vec<u8> {
    pattern!(PREFIX, r#"\bsuspend\s+\{|\$+\s*""#);
    pattern!(FUN, r"\bfun\s+interface\s+[A-Za-z_]");
    pattern!(GENERIC, r"\b([A-Za-z_]\w*)<[^<>\n(){}]+>(\(|\s*\{)");
    pattern!(ARR, r"=\s*\[\]");
    pattern!(OVERRIDE, r"\boverride\(\)");
    pattern!(COMMA, r",\s*\n\s*[\])]");
    pattern!(OPTIONS, r"(?ms)( withOptions \{[^}]*\})");
    pattern!(VIEW, r"(?m)findViewById\([^\n]*\)\.[^\n]*=[^\n]*");
    pattern!(GRADLE, r"(?m)^[^\n]*\.value = (?:listOf\([^)]*\)|[^\n]+)");
    pattern!(OPEN, r"(?s)\ballOpen\s*\{[^}]*\}");
    let mut out = src.to_vec();
    for m in PREFIX.find_iter(src) {
        out[m.start()..m.end() - 1].fill(b' ')
    }
    for m in FUN.find_iter(src) {
        out[m.start()..m.start() + 3].fill(b' ')
    }
    for c in GENERIC.captures_iter(src) {
        pad(
            &mut out[c.get(0).unwrap().range()],
            &[&c[1], &c[2]].concat(),
        )
    }
    replace(&mut out, &ARR, b"= 0");
    replace(&mut out, &OVERRIDE, b"masked__()");
    for m in COMMA.find_iter(src) {
        out[m.start()] = b' '
    }
    for m in OPTIONS.find_iter(src) {
        blank(&mut out[m.range()]);
    }
    replace(&mut out, &VIEW, b"findViewById(R.id.masked)");
    if script {
        for (regex, replacement) in [
            (&*GRADLE, &b"maskedGradleOptionValue()"[..]),
            (&*OPEN, b"run {}"),
        ] {
            for m in regex.find_iter(src) {
                let lines = &mut out[m.range()];
                blank(lines);
                if let Some(line) = lines.split_mut(|&c| c == b'\n').next() {
                    pad(line, replacement)
                }
            }
        }
    }
    out
}

// In statement position the pinned Kotlin grammar can read annotations
// before a declaration as annotated expressions, with no error node: the
// declaration disappears and its members become free functions. Two or more
// annotations before `class` or `interface` do, and so can one, depending on
// what follows. Find each annotated expression that starts inside a run of
// annotations and swallows the declaration the run leads into. Blank the
// run's annotations after the first; once only the first is left, blank it
// too. A declaration without annotations parses. Nothing reads annotation
// nodes from the Kotlin tree, and declarations that already parse are left
// alone. Returns whether the input changed, so the caller parses it again.
pub(super) fn kotlin_lost(root: Node, masked: &mut [u8]) -> bool {
    if !masked.contains(&b'@') {
        return false;
    }
    let annotated = |n: Node| {
        n.ty() == b"prefix_expression"
            && n.all_children()
                .first()
                .is_some_and(|c| c.ty() == b"annotation")
    };
    let mut lost = std::collections::HashMap::new();
    let mut pending = vec![(root, 0)];
    while let Some((node, depth)) = pending.pop() {
        if depth >= super::LIMIT {
            continue;
        }
        let children = node.all_children();
        if annotated(node) {
            // An annotation can also wrap a declaration the grammar did
            // parse; that declaration is extracted and stays as it is.
            let mut operand = node;
            while annotated(operand) {
                let Some(&last) = operand.all_children().last() else {
                    break;
                };
                operand = last;
            }
            if operand.ty().ends_with(b"_declaration") {
                pending.push((operand, depth + 1));
                continue;
            }
            // Inner expressions are checked again after the next parse.
            lost.insert(node.start(), node.end());
            continue;
        }
        pending.extend(children.into_iter().map(|c| (c, depth + 1)));
    }
    if lost.is_empty() {
        return false;
    }
    let mut changed = false;
    for (run, keyword) in kotlin_runs(masked) {
        // The expression starts at one of the run's annotations and must
        // swallow the declaration itself, not just an annotation the
        // grammar split off before a declaration it parsed.
        if !run
            .iter()
            .any(|a| lost.get(&a.start).is_some_and(|&end| keyword < end))
        {
            continue;
        }
        let rest = &run[1..];
        let range = match rest.first() {
            Some(first) => first.start..rest.last().unwrap().end,
            None => run[0].clone(),
        };
        blank(&mut masked[range]);
        changed = true;
    }
    changed
}

// Runs of annotations that lead, past modifiers, into a declaration
// keyword, with the keyword's offset.
pub(super) fn kotlin_runs(src: &[u8]) -> Vec<(Vec<std::ops::Range<usize>>, usize)> {
    const MODIFIERS: &[&[u8]] = &[
        b"public",
        b"private",
        b"protected",
        b"internal",
        b"abstract",
        b"final",
        b"open",
        b"sealed",
        b"data",
        b"enum",
        b"annotation",
        b"inner",
        b"value",
        b"inline",
        b"override",
        b"lateinit",
        b"const",
        b"suspend",
        b"tailrec",
        b"operator",
        b"infix",
        b"external",
        b"expect",
        b"actual",
        b"companion",
    ];
    const DECLARATIONS: &[&[u8]] = &[
        b"class",
        b"interface",
        b"object",
        b"fun",
        b"val",
        b"var",
        b"typealias",
    ];
    let ident = |c: u8| c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80;
    let code = crate::c::strip(src);
    let skip_space = |mut at: usize| {
        while code.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1
        }
        at
    };
    let name_end = |mut at: usize| {
        while code.get(at).copied().is_some_and(ident) {
            at += 1
        }
        at
    };
    // Annotation arguments are constants (string contents are stripped),
    // so a brace or semicolon closes no bracket opened before it. Match the
    // brackets in one pass, so a run of unclosed ones costs linear time.
    let mut closes = std::collections::HashMap::new();
    let (mut parens, mut squares) = (Vec::new(), Vec::new());
    for (i, &c) in code.iter().enumerate() {
        match c {
            b'(' => parens.push(i),
            b'[' => squares.push(i),
            b')' | b']' => {
                let open = if c == b')' { &mut parens } else { &mut squares };
                if let Some(at) = open.pop() {
                    closes.insert(at, i + 1);
                }
            }
            b'{' | b'}' | b';' => {
                parens.clear();
                squares.clear();
            }
            _ => {}
        }
    }
    // Type arguments of an annotation are short and on one line.
    let angle = |at: usize| {
        let mut depth = 0usize;
        for (i, &c) in code[at..].iter().enumerate().take(256) {
            match c {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(at + i + 1);
                    }
                }
                b'\n' | b'{' | b'}' | b';' => return None,
                _ => {}
            }
        }
        None
    };
    // One annotation starting at "@": an optional use-site target, then a
    // bracketed group or a dotted name with optional immediate arguments.
    let annotation = |at: usize| -> Option<usize> {
        let mut i = at + 1;
        let end = name_end(i);
        if end > i && code.get(end) == Some(&b':') {
            i = end + 1
        }
        if code.get(i) == Some(&b'[') {
            return closes.get(&i).copied();
        }
        let mut end = name_end(i);
        if end == i || code[i].is_ascii_digit() {
            return None;
        }
        while code.get(end) == Some(&b'.') && name_end(end + 1) > end + 1 {
            end = name_end(end + 1)
        }
        if code.get(end) == Some(&b'<') {
            end = angle(end)?
        }
        if code.get(end) == Some(&b'(') {
            end = *closes.get(&end)?
        }
        Some(end)
    };
    let mut runs = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if code[i] != b'@' || (i > 0 && ident(code[i - 1])) {
            i += 1;
            continue;
        }
        let mut run = Vec::new();
        let mut at = i;
        while code.get(at) == Some(&b'@') {
            let Some(end) = annotation(at) else { break };
            run.push(at..end);
            at = skip_space(end);
        }
        if run.is_empty() {
            i += 1;
            continue;
        }
        i = run.last().unwrap().end;
        let mut next = at;
        loop {
            let end = name_end(next);
            let w = &code[next..end];
            if MODIFIERS.contains(&w) {
                next = skip_space(end);
                continue;
            }
            if DECLARATIONS.contains(&w) {
                runs.push((run, next));
            }
            break;
        }
    }
    runs
}

// The pinned PHP grammar allows no constant in an enum body: the enum ends
// in an error at `const` and every member after it is lost. Parse a
// constant, typed or not, as a bare case instead. Extraction sees the
// original keyword and publishes each element as the class constant it is.
// A form other than `NAME = value` elements keeps its parse error.
pub(super) fn php(src: &[u8]) -> Vec<u8> {
    pattern!(
        ENUM,
        r"(?i)\benum\s+[A-Za-z_\x80-\xff][\w\x80-\xff]*[^{;]*\{"
    );
    pattern!(
        CONST,
        r"(?i)^((?:(?:final|public|protected|private)\s+)*const)(?:\s+(\(?\s*\??\\?[A-Za-z_\x80-\xff][\w\x80-\xff\\]*(?:\s*\)?\s*[|&]\s*\(?\s*\\?[A-Za-z_\x80-\xff][\w\x80-\xff\\]*)*\s*\)?))?\s+[A-Za-z_\x80-\xff][\w\x80-\xff]*\s*="
    );
    // A string or comment may hold enum-like text, a quote or a semicolon.
    let comments = php_blank_comments(src, false);
    let code = php_blank_code(src, false);
    let mut out = src.to_vec();
    // Each byte is scanned once: a match inside an enum already scanned is
    // skipped, and an enum that never closes ends the search.
    let mut scanned = 0;
    for m in ENUM.find_iter(&code) {
        if m.start() < scanned
            || (m.start() > 0 && matches!(code[m.start() - 1], b'$' | b'>' | b':'))
        {
            continue;
        }
        let (mut depth, mut nested, mut stmt) = (1usize, 0usize, m.end());
        scanned = code.len();
        for i in m.end()..code.len() {
            match code[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    match depth {
                        0 => {
                            scanned = i + 1;
                            break;
                        }
                        1 => (stmt, nested) = (i + 1, 0),
                        _ => {}
                    }
                }
                b'(' | b'[' => nested += 1,
                b')' | b']' => nested = nested.saturating_sub(1),
                b';' if depth == 1 => {
                    php_enum_const(&code[..i], &comments, stmt, nested, &CONST, &mut out);
                    stmt = i + 1;
                    nested = 0;
                }
                _ => {}
            }
        }
    }
    out
}

// A copy of PHP source with its comments blanked, line breaks kept, and
// its strings kept. `in_php` says whether the text starts inside PHP code
// rather than inline HTML.
pub(super) fn php_blank_comments(text: &[u8], in_php: bool) -> Vec<u8> {
    php_blank(text, false, in_php)
}

// A copy of PHP source with comments, string literals and inline HTML
// blanked, line breaks kept. Strings, heredocs and nowdocs can span lines.
pub(super) fn php_blank_code(text: &[u8], in_php: bool) -> Vec<u8> {
    php_blank(text, true, in_php)
}

fn php_blank(text: &[u8], code: bool, mut in_php: bool) -> Vec<u8> {
    let find = |text: &[u8], from: usize, needle: &[u8]| {
        text[from..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|p| from + p)
    };
    let mut out = text.to_vec();
    let mut i = 0;
    while i < out.len() {
        if !in_php {
            // Inline HTML runs to the next open tag; its quotes open nothing.
            let open = find(&out, i, b"<?").unwrap_or(out.len());
            if code {
                blank(&mut out[i..open]);
            }
            i = open + 2;
            in_php = true;
            continue;
        }
        let (end, literal) = match out[i] {
            b'?' if out.get(i + 1) == Some(&b'>') => {
                i += 2;
                in_php = false;
                continue;
            }
            b'\'' | b'"' | b'`' => (php_quoted_end(&out, i), true),
            b'<' if out[i..].starts_with(b"<<<") => match php_heredoc_end(&out, i) {
                Some(end) => (end, true),
                None => {
                    i += 3;
                    continue;
                }
            },
            b'/' if out.get(i + 1) == Some(&b'*') => {
                (find(&out, i + 2, b"*/").map_or(out.len(), |p| p + 2), false)
            }
            // A line comment ends at the line break or at a close tag.
            b'/' | b'#'
                if out[i] == b'#' && out.get(i + 1) != Some(&b'[')
                    || out[i] == b'/' && out.get(i + 1) == Some(&b'/') =>
            {
                let line = find(&out, i, b"\n").unwrap_or(out.len());
                let close = find(&out[..line], i, b"?>").unwrap_or(line);
                (close, false)
            }
            _ => {
                i += 1;
                continue;
            }
        };
        if code || !literal {
            blank(&mut out[i..end]);
        }
        i = end;
    }
    out
}

// The end of the quoted string starting at `start`. A double-quoted or
// backtick string can interpolate `{$...}` or `${...}`, whose code holds
// braces and strings of its own. An explicit stack keeps deep nesting off
// the call stack, and each byte is read once.
fn php_quoted_end(text: &[u8], start: usize) -> usize {
    // Each entry: the quote, and the brace depth of an open interpolation.
    let mut stack = vec![(text[start], 0usize)];
    let mut j = start + 1;
    while j < text.len() {
        let (quote, depth) = stack.last_mut().unwrap();
        let c = text[j];
        if *depth == 0 {
            if c == b'\\' {
                j += 2;
                continue;
            }
            if c == *quote {
                stack.pop();
                j += 1;
                if stack.is_empty() {
                    return j;
                }
                continue;
            }
            let next = text.get(j + 1).copied();
            if *quote != b'\'' && matches!((c, next), (b'{', Some(b'$')) | (b'$', Some(b'{'))) {
                *depth = 1;
                j += 2;
                continue;
            }
        } else {
            match c {
                b'{' => *depth += 1,
                b'}' => *depth -= 1,
                b'\'' | b'"' | b'`' => stack.push((c, 0)),
                _ => {}
            }
        }
        j += 1;
    }
    text.len()
}

// The end of a heredoc or nowdoc starting at `<<<`: past its closing
// identifier, which begins a line after optional indentation. One never
// closed runs to the end, like an unterminated string, so no text is
// scanned twice.
fn php_heredoc_end(text: &[u8], at: usize) -> Option<usize> {
    let ident = |c: u8| c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80;
    let mut i = at + 3;
    while matches!(text.get(i), Some(b' ' | b'\t')) {
        i += 1
    }
    let quoted = matches!(text.get(i), Some(b'\'' | b'"'));
    i += quoted as usize;
    let start = i;
    while text.get(i).copied().is_some_and(ident) {
        i += 1
    }
    let label = &text[start..i];
    if label.is_empty() || label[0].is_ascii_digit() {
        return None;
    }
    i += quoted as usize;
    let Some(first) = text
        .get(i..)
        .and_then(|rest| rest.iter().position(|&c| c == b'\n'))
    else {
        return Some(text.len());
    };
    let mut line = i + first + 1;
    loop {
        let mut j = line;
        while matches!(text.get(j), Some(b' ' | b'\t')) {
            j += 1
        }
        if text[j..].starts_with(label) && !text.get(j + label.len()).copied().is_some_and(ident) {
            return Some(j + label.len());
        }
        let Some(next) = text[line..].iter().position(|&c| c == b'\n') else {
            return Some(text.len());
        };
        line += next + 1;
    }
}

// Rewrite the enum member from `at` to the end of `code` when it is a
// constant whose elements, split at commas outside brackets, each start
// with `NAME =`.
fn php_enum_const(
    code: &[u8],
    comments: &[u8],
    mut at: usize,
    nested: usize,
    re: &Regex,
    out: &mut [u8],
) {
    while at < code.len() && code[at].is_ascii_whitespace() {
        at += 1
    }
    // Skip attribute groups; the grammar accepts them on a case.
    while code[at..].starts_with(b"#[") {
        let mut depth = 0usize;
        let Some(close) = code[at + 1..].iter().position(|&c| {
            depth = match c {
                b'[' => depth + 1,
                b']' => depth - 1,
                _ => depth,
            };
            depth == 0
        }) else {
            return;
        };
        at += close + 2;
        while at < code.len() && code[at].is_ascii_whitespace() {
            at += 1
        }
    }
    let Some(cap) = re.captures(&code[at..]) else {
        return;
    };
    pattern!(ELEMENT, r"^\s*[A-Za-z_\x80-\xff][\w\x80-\xff]*\s*=");
    let value = at + cap.get(0).unwrap().end();
    // Never rewrite across a close tag into inline HTML. Search the view
    // with strings blanked: `?>` inside a string closes nothing.
    if code[at..].windows(2).any(|w| w == b"?>") {
        return;
    }
    // Each element is `NAME = value` with a value: the strings are blank in
    // `code`, so read the value from the text with only comments blanked.
    let (mut depth, mut from) = (0usize, value);
    for i in value..=code.len() {
        let c = code.get(i).copied().unwrap_or(b',');
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if comments[from..i].trim_ascii().is_empty() {
                    return;
                }
                if i == code.len() {
                    break;
                }
                let Some(next) = ELEMENT.find(&code[i + 1..]) else {
                    return;
                };
                from = i + 1 + next.end();
            }
            _ => {}
        }
    }
    if nested == 0 {
        // A case value must be a string or integer literal, so blank the
        // values and later elements: the member parses as a bare case up
        // to its semicolon.
        // Keep line breaks inside the modifiers, so later lines keep theirs.
        // A declared type (PHP 8.3) goes too: a case has none, and the
        // published constant, like a class constant's, starts at its name.
        let head = cap.get(2).or(cap.get(1)).unwrap().end();
        let keyword = &mut out[at..at + head];
        blank(keyword);
        keyword[..4].copy_from_slice(b"case");
        blank(&mut out[value - 1..code.len()]);
    }
}

/// The F# grammar supports ordinary interpolation, but rejects verbatim,
/// multi-dollar and escaped-brace variants. Remove their sigils, leaving
/// verbatim escaping and all source spans intact.
pub(super) fn fsharp(input: &[u8]) -> Vec<u8> {
    fsharp_scan(input, false, 0)
}

// Both scans must agree on where a literal ends. During call resolution,
// leave an operand in place of each literal and retain byte and line offsets.
pub(crate) fn fsharp_calls(source: &str) -> String {
    String::from_utf8(fsharp_scan(source.as_bytes(), true, 32)).unwrap()
}

// Go's unqualified parenthesized and juxtaposition scans skip the entire
// string. Only the pipeline and qualified scans look through interpolation.
pub(crate) fn fsharp_direct(source: &str) -> String {
    String::from_utf8(fsharp_scan(source.as_bytes(), true, 0)).unwrap()
}

// Keep only the expressions of interpolated strings visible to call scanning.
// A format/alignment suffix starts at the top level, never in e.g. pair(x,y).
fn interpolation_ranges(s: &[u8], dollars: usize) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'{' {
            i += 1;
            continue;
        }
        let open = i;
        while s.get(i) == Some(&b'{') {
            i += 1;
        }
        if ((i - open) / dollars) % 2 == 0 {
            continue;
        }
        let start = i;
        let mut end = None;
        let mut depth = 0usize;
        let mut comment = 0usize;
        while i < s.len() {
            if s[i..].starts_with(b"(*") {
                comment += 1;
                i += 2;
            } else if comment > 0 && s[i..].starts_with(b"*)") {
                comment -= 1;
                i += 2;
            } else if comment > 0 {
                i += 1;
            } else if s[i..].starts_with(b"//") {
                i += s[i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .unwrap_or(s.len() - i);
            } else if depth == 0 && s[i] == b'}' {
                let close = i;
                while s.get(i) == Some(&b'}') {
                    i += 1;
                }
                if i - close >= dollars {
                    ranges.push(start..end.unwrap_or(close));
                    break;
                }
            } else {
                match s[i] {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                    b':' | b',' if depth == 0 && end.is_none() => end = Some(i),
                    _ => {}
                }
                i += 1;
            }
        }
    }
    ranges
}

fn fsharp_scan(input: &[u8], calls: bool, remaining: u8) -> Vec<u8> {
    let mut out = input.to_vec();
    let mut i = 0;
    while i < input.len() {
        let token = i;
        let mut literal = false;
        let mut interpolation = None;
        if input[i..].starts_with(b"//") {
            i += input[i..]
                .iter()
                .position(|b| *b == b'\n')
                .unwrap_or(input.len() - i);
        } else if input[i..].starts_with(b"(*") {
            let mut depth = 1;
            i += 2;
            while i < input.len() && depth > 0 {
                if input[i..].starts_with(b"(*") {
                    depth += 1;
                    i += 2
                } else if input[i..].starts_with(b"*)") {
                    depth -= 1;
                    i += 2
                } else {
                    i += 1
                }
            }
        } else if input[i..].starts_with(b"'\"'") {
            literal = true;
            i += 3
        } else if matches!(input[i], b'@' | b'$' | b'"') {
            let start = i;
            let mut verbatim = false;
            let mut dollars = 0;
            while let Some(c) = input.get(i) {
                match c {
                    b'$' => dollars += 1,
                    b'@' if !verbatim => verbatim = true,
                    _ => break,
                }
                i += 1;
            }
            if input.get(i) != Some(&b'"') {
                continue;
            }
            literal = true;
            let quote = i;
            let triple = !verbatim && input[i..].starts_with(b"\"\"\"");
            if triple {
                i += 3;
                i += input[i..]
                    .windows(3)
                    .position(|s| s == b"\"\"\"")
                    .map_or(input.len() - i, |pos| pos + 3);
            } else {
                i += 1;
                while i < input.len() {
                    let c = input[i];
                    i += 1;
                    if verbatim && c == b'"' && input.get(i) == Some(&b'"') {
                        i += 1
                    } else if c == b'"' {
                        break;
                    } else if !verbatim && c == b'\\' && i < input.len() {
                        i += 1
                    }
                }
            }
            if calls && dollars > 0 && remaining > 0 {
                interpolation = Some((quote + 1, dollars));
            }
            if !calls
                && dollars > 0
                && (verbatim
                    || dollars > 1
                    || !triple
                        && input[quote + 1..i]
                            .windows(2)
                            .any(|s| matches!(s, b"{{" | b"}}")))
            {
                out[start..quote].fill(b' ');
                if verbatim {
                    out[quote - 1] = b'@'
                }
            }
        } else {
            i += 1;
            continue;
        }
        if calls {
            for b in &mut out[token..i] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            if literal {
                out[token] = b'0';
            }
            if let Some((base, dollars)) = interpolation {
                for part in interpolation_ranges(&input[base..i], dollars) {
                    let span = base + part.start..base + part.end;
                    out[span.clone()].copy_from_slice(&fsharp_scan(
                        &input[span],
                        true,
                        remaining - 1,
                    ));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod identifier_tests {
    // A Ruby heredoc body and an OCaml quoted string end at a word, so their
    // bodies keep their bytes; code outside them is still masked.
    #[test]
    fn literal_bodies_are_never_masked() {
        let ruby = "a = <<Xx\n\u{c9}\nXx\nb = <<~XX\n  \u{c9}\n  XX\nclass \u{c9}cran; end\n";
        let mut masked = ruby.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Constants);
        let masked = String::from_utf8(masked).unwrap();
        assert!(
            masked.starts_with("a = <<Xx\n\u{c9}\nXx\nb = <<~XX\n  \u{c9}\n  XX\n"),
            "{masked}"
        );
        assert!(masked.ends_with("class Xxcran; end\n"), "{masked}");
        // A shift is no opener, and an opener that never closes protects
        // nothing, so the constant after them is still masked.
        let shifted = "x = (1)<<Shift\ny = <<Never\nclass \u{c9}cran; end\n";
        let mut masked = shifted.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Constants);
        assert!(String::from_utf8(masked)
            .unwrap()
            .ends_with("class Xxcran; end\n"));
        let ocaml = "let s = {xx|\u{e9}|xx}\nlet caf\u{e9} = 1\n";
        let mut masked = ocaml.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Ascii);
        assert_eq!(
            String::from_utf8(masked).unwrap(),
            "let s = {xx|\u{e9}|xx}\nlet cafxx = 1\n"
        );
    }

    // Dollar-quoted SQL strings keep their bytes, tags included, so one
    // string's tag cannot be masked into another's; names around them are.
    #[test]
    fn sql_dollar_quotes_are_never_masked() {
        let sql = "SELECT $\u{e9}$before $\u{436}$ after$\u{e9}$, \u{436}\u{436} FROM t;\n";
        let mut masked = sql.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Sql);
        assert_eq!(
            String::from_utf8(masked).unwrap(),
            "SELECT $\u{e9}$before $\u{436}$ after$\u{e9}$, \u{e9}\u{e9} FROM t;\n"
        );
        // A tag inside a string opens nothing; parameters are no tags.
        let sql = "SELECT '$unused$', $\u{e9}$before $\u{436}$ \" after$\u{e9}$;\nINSERT INTO t VALUES ($1,$2);\nCREATE TABLE \u{436}\u{436} (id INT);\nINSERT INTO t VALUES ($1,$2);\n";
        let mut masked = sql.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Sql);
        let masked = String::from_utf8(masked).unwrap();
        assert!(
            masked.contains("$\u{e9}$before $\u{436}$ \" after$\u{e9}$"),
            "{masked}"
        );
        assert!(
            masked.contains("CREATE TABLE \u{e9}\u{e9} (id INT)"),
            "{masked}"
        );
        // An unmatched opener does not stop later quotes being found.
        let sql = "SELECT $a$ x; SELECT $b$\u{436}$b$, \u{436};\n";
        let mut masked = sql.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Sql);
        assert_eq!(
            String::from_utf8(masked).unwrap(),
            "SELECT $a$ x; SELECT $b$\u{436}$b$, \u{e9};\n"
        );
    }

    // Layout-sensitive grammars read columns in characters: with `columns`,
    // every line keeps its byte length and its character count.
    #[test]
    fn column_mask_keeps_bytes_and_character_columns() {
        let src = "run = (\"\u{e9}\", do putStrLn \"a\"\n               putStrLn \"b\")\n\u{5408}\u{8ba1} \u{c9}cran \u{1d41a}x = 1\n";
        let mut masked = src.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Columns);
        let masked = String::from_utf8(masked).expect("the mask writes whole characters");
        assert_ne!(masked, src);
        for (before, after) in src.lines().zip(masked.lines()) {
            assert_eq!(before.len(), after.len(), "{after}");
            assert_eq!(before.chars().count(), after.chars().count(), "{after}");
        }
        assert!(masked.contains("\u{c9}cran"), "{masked}");
        assert!(
            !masked.contains('\u{5408}') && !masked.contains('\u{1d41a}'),
            "{masked}"
        );
    }
}
