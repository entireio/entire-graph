//! Comment scanning for markup and template languages. It finds the comments
//! that may be dropped, the regions whose text must be kept byte for byte
//! (attribute values, code blocks, raw-text elements, CDATA), the script
//! regions a grammar can key, and the tags whose inner whitespace only
//! separates attributes. Anything it cannot read with certainty (an
//! unterminated comment, tag, literal or code block) makes the whole scan
//! fail, so the file keeps the plain text comparison.
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Flavor {
    Xml,
    Razor,
    Blade,
    Liquid,
    Vue,
    Svelte,
    Astro,
}

impl Flavor {
    pub(crate) fn of(language: &str) -> Option<Flavor> {
        Some(match language {
            "MSBuild Project" | "XAML" => Flavor::Xml,
            "Razor" => Flavor::Razor,
            "Blade" => Flavor::Blade,
            "Liquid" => Flavor::Liquid,
            "Vue" => Flavor::Vue,
            "Svelte" => Flavor::Svelte,
            "Astro" => Flavor::Astro,
            _ => return None,
        })
    }

    fn html(self) -> bool {
        matches!(self, Flavor::Vue | Flavor::Svelte | Flavor::Astro)
    }
}

#[derive(Default)]
pub(crate) struct Scan {
    /// Comments to drop (a comment alone on its line takes the line along).
    pub drops: Vec<Range<usize>>,
    /// Script regions and whether they are TypeScript.
    pub scripts: Vec<(Range<usize>, bool)>,
    /// Regions kept byte for byte, whitespace included.
    pub raw: Vec<Range<usize>>,
    /// Tag interiors, where whitespace only separates attributes.
    pub tags: Vec<Range<usize>>,
}

const RAW_ELEMENTS: &[&str] = &[
    "style",
    "textarea",
    "title",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
    "pre",
    "script",
];

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

// The end of a quoted literal opened at `at`, backslash escapes honoured.
// Single quotes may be apostrophes in prose, so a single-quoted literal that
// reaches a line end is not one: None tells the caller to treat `'` as text.
fn quoted_end(src: &[u8], at: usize) -> Option<usize> {
    let quote = src[at];
    let mut j = at + 1;
    while j < src.len() {
        match src[j] {
            b'\\' => j += 1,
            b'\n' if quote != b'`' && quote != b'"' => return None,
            b if b == quote => return Some(j + 1),
            _ => {}
        }
        j += 1;
    }
    None
}

// The end of a code region that opened with `open` at `at` and closes with
// its matching `close`, skipping quoted literals (and `${...}` inside
// template literals) and line and block comments. None when it never closes.
fn balanced_end(src: &[u8], at: usize, open: u8, close: u8) -> Option<usize> {
    balanced_end_at(src, at, open, close, 0, false)
}

// A JavaScript expression in braces (Svelte, Astro), where a `/` after an
// operator opens a regex literal.
fn js_expression_end(src: &[u8], at: usize) -> Option<usize> {
    balanced_end_at(src, at, b'{', b'}', 0, true)
}

// Nesting beyond this many literal and interpolation levels is not read:
// the file keeps the text comparison instead of exhausting the stack.
const MAX_NESTING: usize = 64;

fn balanced_end_at(
    src: &[u8],
    at: usize,
    open: u8,
    close: u8,
    level: usize,
    regex: bool,
) -> Option<usize> {
    balanced_from(src, at, 0, open, close, level, regex)
}

// The end of a balanced region, scanning from `at` with `depth` brackets
// already open.
fn balanced_from(
    src: &[u8],
    at: usize,
    depth: usize,
    open: u8,
    close: u8,
    level: usize,
    regex: bool,
) -> Option<usize> {
    if level > MAX_NESTING {
        return None;
    }
    let mut depth = depth;
    let mut j = at;
    // The last byte that is not whitespace, to tell a regex from division.
    let mut last = b'(';
    // A comment came after `last`.
    let mut commented = false;
    while j < src.len() {
        let b = src[j];
        if !b.is_ascii_whitespace() && !src[j..].starts_with(b"//") && !src[j..].starts_with(b"/*")
        {
            // JavaScript reads a vertical tab and non-ASCII spaces (U+00A0,
            // U+FEFF, U+2028) as whitespace, which this scan does not model:
            // a `/` right after such a byte gets no keys.
            if regex
                && b == b'/'
                && src[..j]
                    .trim_ascii_end()
                    .last()
                    .is_some_and(|&c| c >= 0x80 || c == 0x0b)
            {
                return None;
            }
            // A comment between `++`/`--` (or its operand) and a `/` hides
            // whether the operator is postfix: no keys.
            if regex && b == b'/' && commented && matches!(last, b'+' | b'-') {
                return None;
            }
            // After `}` a `/` divides an object literal or opens a regex
            // after a block: which one is not modelled, so no keys.
            if regex && b == b'/' && last == b'}' {
                return None;
            }
            // After a postfix `++` or `--` (one that follows a name or `]` on
            // the same line) a `/` divides: nothing increments a regex. After a prefix
            // one it opens a regex; `a+++/` could be either, so no keys.
            let mut postfix = false;
            if regex && b == b'/' {
                let before = src[..j].trim_ascii_end();
                if before.ends_with(b"++") || before.ends_with(b"--") {
                    let operand = &before[..before.len() - 2];
                    if operand.ends_with(b"+") || operand.ends_with(b"-") {
                        return None;
                    }
                    // After `)` (`if (c) ++x`) or a line break (a new
                    // statement) the `++` may be a prefix one: no keys.
                    let trimmed = operand.trim_ascii_end();
                    // A non-ASCII name byte (`café`) or a vertical tab, which
                    // JavaScript reads as whitespace, cannot be classified.
                    if trimmed.last().is_some_and(|&c| c >= 0x80 || c == 0x0b) {
                        return None;
                    }
                    if trimmed.ends_with(b")")
                        || trimmed.ends_with(b"*/")
                        || operand[trimmed.len()..]
                            .iter()
                            .any(|&c| c == b'\n' || c == b'\r')
                    {
                        return None;
                    }
                    postfix = trimmed.last().is_some_and(|&c| {
                        c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | b']')
                    }) && !after_keyword(src, before.len() - 2);
                }
            }
            if regex && b == b'/' && !postfix && (regex_may_start(last) || after_keyword(src, j)) {
                j = regex_end(src, j)?;
                last = b'/';
                continue;
            }
            last = b;
            commented = false;
        }
        if src[j..].starts_with(b"//") {
            j += src[j..].iter().position(|&c| c == b'\n')?;
            commented = true;
            continue;
        }
        if src[j..].starts_with(b"/*") {
            j += find(&src[j + 2..], b"*/")? + 4;
            commented = true;
            continue;
        }
        // A Razor comment inside a code block may hold braces.
        if !regex && src[j..].starts_with(b"@*") {
            j += find(&src[j + 2..], b"*@")? + 4;
            continue;
        }
        if b == b'"' || b == b'`' {
            j = template_end_at(src, j, level + 1, regex)?;
            continue;
        }
        if b == b'\'' {
            // A char literal or a quoted string; an apostrophe in markup
            // text inside a code block is just a byte.
            if let Some(end) = quoted_end(src, j) {
                j = end;
                continue;
            }
        }
        if b == open {
            depth += 1;
        } else if b == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(j + 1);
            }
        }
        j += 1;
    }
    None
}

// Whether the word before `at` (past whitespace) is a JavaScript keyword
// after which `/` opens a regex (`typeof /x/`, `return /x/`).
fn after_keyword(src: &[u8], at: usize) -> bool {
    let end = src[..at]
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(0, |p| p + 1);
    let start = src[..end]
        .iter()
        .rposition(|b| !(b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$'))
        .map_or(0, |p| p + 1);
    // A property named like a keyword (`item.new / 2`, `x?.in`) is a value.
    let before = src[..start].trim_ascii_end();
    if before.ends_with(b".") {
        return false;
    }
    [
        &b"typeof"[..],
        b"return",
        b"in",
        b"of",
        b"instanceof",
        b"new",
        b"delete",
        b"void",
        b"throw",
        b"case",
        b"do",
        b"else",
        b"yield",
        b"await",
    ]
    .contains(&&src[start..end])
}

// After these bytes a JavaScript `/` opens a regex literal, not division.
fn regex_may_start(last: u8) -> bool {
    matches!(
        last,
        b'(' | b','
            | b'='
            | b':'
            | b'['
            | b'!'
            | b'&'
            | b'|'
            | b'?'
            | b'{'
            | b';'
            | b'+'
            | b'-'
            | b'*'
            | b'%'
            | b'>'
            | b'~'
            | b'^'
    )
}

// The end of a regex literal opened at `at`, character classes and escapes
// honoured, flags included. None when it reaches a line end.
fn regex_end(src: &[u8], at: usize) -> Option<usize> {
    let mut j = at + 1;
    let mut class = false;
    while j < src.len() {
        match src[j] {
            b'\\' => j += 1,
            b'\n' => return None,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => {
                j += 1;
                while j < src.len() && src[j].is_ascii_alphabetic() {
                    j += 1;
                }
                return Some(j);
            }
            _ => {}
        }
        j += 1;
    }
    None
}

// A double-quoted or template literal, including nested `${...}` and C#
// `{...}` interpolation holes that hold their own literals.
fn template_end(src: &[u8], at: usize) -> Option<usize> {
    template_end_at(src, at, 0, false)
}

fn template_end_at(src: &[u8], at: usize, level: usize, regex: bool) -> Option<usize> {
    if level > MAX_NESTING {
        return None;
    }
    let quote = src[at];
    // A C# raw string (`"""`) is not modelled.
    if src[at..].starts_with(b"\"\"\"") {
        return None;
    }
    // C# interpolated strings (`$"..."`, `$@"..."`, `@$"..."`) hold code in
    // `{...}` holes, with `{{` for a literal brace.
    let before = |k: usize| at.checked_sub(k).map(|p| src[p]);
    let interpolated = quote == b'"'
        && (before(1) == Some(b'$') || (before(1) == Some(b'@') && before(2) == Some(b'$')));
    // A C# verbatim string (`@"..."`, `$@"..."`, `@$"..."`) takes a backslash
    // literally and escapes a quote by doubling it.
    let verbatim = quote == b'"'
        && (before(1) == Some(b'@') || (before(1) == Some(b'$') && before(2) == Some(b'@')));
    let mut j = at + 1;
    while j < src.len() {
        match src[j] {
            b'"' if verbatim && src.get(j + 1) == Some(&b'"') => {
                j += 2;
                continue;
            }
            b'\\' if !verbatim => j += 1,
            b'$' if quote == b'`' && src.get(j + 1) == Some(&b'{') => {
                j = balanced_end_at(src, j + 1, b'{', b'}', level + 1, regex)?;
                continue;
            }
            b'{' if interpolated => {
                if src.get(j + 1) == Some(&b'{') {
                    j += 2;
                    continue;
                }
                j = balanced_end_at(src, j, b'{', b'}', level + 1, regex)?;
                continue;
            }
            b if b == quote => return Some(j + 1),
            _ => {}
        }
        j += 1;
    }
    None
}

// Whether a quoted attribute value leaves template code open: in Razor a
// trailing `@`, or more opening than closing brackets after the first `@(`
// or `@{`; in Blade or Liquid a `{{`, `{%` or `{!!` after the last matching
// closer. One pass per rule, so a long value costs linear time.
fn unclosed_template(flavor: Flavor, value: &[u8]) -> bool {
    let find = |needle: &[u8]| value.windows(needle.len()).position(|w| w == needle);
    let rfind = |needle: &[u8]| value.windows(needle.len()).rposition(|w| w == needle);
    match flavor {
        Flavor::Razor => {
            if value.ends_with(b"@") {
                return true;
            }
            [(&b"@("[..], b'(', b')'), (b"@{", b'{', b'}')]
                .iter()
                .any(|(opener, open, close)| {
                    find(opener).is_some_and(|k| {
                        let mut depth = 0isize;
                        for &b in &value[k + 1..] {
                            if b == *open {
                                depth += 1;
                            } else if b == *close && depth > 0 {
                                depth -= 1;
                            }
                        }
                        depth > 0
                    })
                })
        }
        Flavor::Blade | Flavor::Liquid => {
            [(&b"{{"[..], &b"}}"[..]), (b"{%", b"%}"), (b"{!!", b"!!}")]
                .iter()
                .any(|(open, close)| {
                    rfind(open).is_some_and(|k| rfind(close).is_none_or(|c| c < k + open.len()))
                })
        }
        _ => false,
    }
}

// The end of a tag that opened at `at` (`<name ...>`), honouring quoted
// attribute values and, in Svelte and Astro, `{...}` attribute expressions.
fn tag_end(src: &[u8], at: usize, flavor: Flavor, raw: &mut Vec<Range<usize>>) -> Option<usize> {
    let mut j = at + 1;
    while j < src.len() {
        match src[j] {
            b'"' | b'\'' => {
                let quote = src[j];
                let end = src[j + 1..].iter().position(|&c| c == quote)? + j + 2;
                // Template code still open at the quote (`value="@("a b")"`,
                // `value="{{ "a b" }}"`) means the quote did not end the
                // value: no keys. Closed code (`href="{{ url }}"`) is fine.
                let value = &src[j + 1..end - 1];
                if unclosed_template(flavor, value) {
                    return None;
                }
                raw.push(j..end);
                j = end;
                continue;
            }
            b'{' if matches!(flavor, Flavor::Svelte | Flavor::Astro) => {
                let end = js_expression_end(src, j)?;
                raw.push(j..end);
                j = end;
                continue;
            }
            b'>' => return Some(j + 1),
            b'<' => return None,
            _ => {}
        }
        j += 1;
    }
    None
}

// The value of attribute `name` in a tag, quoted or bare; None when absent.
// Attributes are read in order, so text inside another attribute's quoted
// value never matches. An attribute expression that cannot be read gives a
// value no rule accepts, so the content keeps every byte.
fn attribute<'a>(tag: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    const UNREAD: &[u8] = b"\0unread";
    let end_of = |k: usize, stop: &dyn Fn(u8) -> bool| {
        (k..tag.len()).find(|&e| stop(tag[e])).unwrap_or(tag.len())
    };
    // Skip `<` and the tag name.
    let mut k = end_of(1, &|b| b.is_ascii_whitespace() || b == b'>' || b == b'/');
    while k < tag.len() {
        let b = tag[k];
        if b.is_ascii_whitespace() || b == b'/' {
            k += 1;
            continue;
        }
        if b == b'>' {
            break;
        }
        if b == b'{' {
            // A Svelte or Astro `{expression}` or `{...spread}` attribute.
            k = js_expression_end(tag, k).unwrap_or(tag.len());
            continue;
        }
        let name_end = end_of(k, &|c| {
            c.is_ascii_whitespace() || matches!(c, b'=' | b'>' | b'/')
        });
        let this = &tag[k..name_end.max(k + 1)];
        k = name_end.max(k + 1);
        while k < tag.len() && tag[k].is_ascii_whitespace() {
            k += 1;
        }
        if tag.get(k) != Some(&b'=') {
            continue;
        }
        k += 1;
        while k < tag.len() && tag[k].is_ascii_whitespace() {
            k += 1;
        }
        let value: &[u8] = match tag.get(k) {
            Some(&q) if q == b'"' || q == b'\'' => {
                let close = tag[k + 1..].iter().position(|&c| c == q).map(|p| k + 1 + p);
                let Some(close) = close else {
                    return this.eq_ignore_ascii_case(name).then_some(UNREAD);
                };
                let v = &tag[k + 1..close];
                k = close + 1;
                v.trim_ascii()
            }
            Some(b'{') => {
                let end = js_expression_end(tag, k);
                k = end.unwrap_or(tag.len());
                UNREAD
            }
            _ => {
                let e = (k..tag.len())
                    .find(|&e| {
                        tag[e].is_ascii_whitespace()
                            || tag[e] == b'>'
                            || tag[e..].starts_with(b"/>")
                    })
                    .unwrap_or(tag.len());
                let v = &tag[k..e];
                k = e;
                v
            }
        };
        if this.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
    None
}

fn tag_name(src: &[u8], at: usize) -> &[u8] {
    let start = at + 1;
    let len = src[start..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b':' | b'_' | b'.'))
        .count();
    &src[start..start + len]
}

/// Scan a markup file. None when any construct is unterminated or cannot be
/// read with certainty.
pub(crate) fn scan(flavor: Flavor, src: &[u8]) -> Option<Scan> {
    let mut out = Scan::default();
    let mut i = 0;
    // Open Vue `<template>` elements: outside one, a top-level element is a
    // block.
    let mut templates = 0usize;
    if flavor == Flavor::Astro {
        let lead = src.len() - src.trim_ascii_start().len();
        if src[lead..].starts_with(b"---") {
            let body = lead + 3;
            let end = find(&src[body..], b"\n---").map(|p| body + p + 1)?;
            out.scripts.push((body..end, true));
            i = end + 3;
        }
    }
    while i < src.len() {
        let rest = &src[i..];
        // XML and HTML comments. Conditional comments and comments a tool
        // reads (`<!--#include`, Knockout's `<!-- ko -->`, ESI) are content,
        // and so is every HTML comment in Blade, Razor and Liquid, whose
        // engines still run the template code written inside one.
        if rest.starts_with(b"<!--") {
            let end = find(&rest[4..], b"-->")? + i + 7;
            let inner = src[i + 4..end - 3].trim_ascii();
            let read_by_tool = rest[4..].starts_with(b"[")
                || rest[4..].starts_with(b"<!")
                || rest[4..].starts_with(b"#")
                || inner.starts_with(b"ko ")
                || inner.starts_with(b"/ko")
                || inner.starts_with(b"esi")
                || super::tool_comment(inner);
            let runs_template = matches!(flavor, Flavor::Blade | Flavor::Razor | Flavor::Liquid);
            if read_by_tool || runs_template {
                out.raw.push(i..end);
            } else {
                out.drops.push(i..end);
            }
            i = end;
            continue;
        }
        if rest.starts_with(b"<![CDATA[") {
            let end = find(&rest[9..], b"]]>")? + i + 12;
            out.raw.push(i..end);
            i = end;
            continue;
        }
        if rest.starts_with(b"<?") {
            let end = find(&rest[2..], b"?>")? + i + 4;
            out.raw.push(i..end);
            i = end;
            continue;
        }
        if rest.starts_with(b"<!") {
            let end = rest.iter().position(|&b| b == b'>')? + i + 1;
            // A DOCTYPE internal subset holds `>` and comment-like entity
            // values that this scan does not model.
            if src[i..end].contains(&b'[') {
                return None;
            }
            out.raw.push(i..end);
            i = end;
            continue;
        }
        if rest.len() > 1 && rest[0] == b'<' && (rest[1].is_ascii_alphabetic() || rest[1] == b'/') {
            let end = tag_end(src, i, flavor, &mut out.raw)?;
            out.tags.push(i..end);
            let closing = rest[1] == b'/';
            let self_closing = src[..end].ends_with(b"/>");
            // HTML tag names ignore case, but in Vue, Svelte and Astro a
            // capitalised name (`<Script>`) is a component, not an element.
            let spelled = String::from_utf8_lossy(tag_name(src, if closing { i + 1 } else { i }))
                .into_owned();
            let name = if flavor.html() {
                spelled
            } else {
                spelled.to_ascii_lowercase()
            };
            i = end;
            // A Vue custom block (`<i18n>`, `<docs>`) is not HTML: its body
            // may be JSON, YAML or Markdown, so the file gets no keys.
            if flavor == Flavor::Vue && !closing && templates == 0 {
                if !matches!(name.as_str(), "template" | "script" | "style") {
                    return None;
                }
            }
            if flavor == Flavor::Vue && name == "template" && !self_closing {
                if closing {
                    templates = templates.saturating_sub(1);
                } else {
                    templates += 1;
                }
            }
            // A template in another language (Pug) is not HTML: `<!--` in it
            // may be text, so the file gets no keys.
            if !closing && flavor.html() && name == "template" {
                let tag = &src[out.tags.last().unwrap().clone()];
                if attribute(tag, b"lang").is_some_and(|l| !l.eq_ignore_ascii_case(b"html")) {
                    return None;
                }
            }
            if !closing
                && !self_closing
                && flavor != Flavor::Xml
                && RAW_ELEMENTS.contains(&name.as_str())
            {
                // The end tag is `</name` followed by `>`, whitespace or `/`,
                // not `</namex>`.
                let close = format!("</{name}");
                let mut from = i;
                let body_end = loop {
                    let at = find_ci(&src[from..], close.as_bytes())? + from;
                    let next = src.get(at + close.len()).copied();
                    if next.is_none_or(|b| b == b'>' || b == b'/' || b.is_ascii_whitespace()) {
                        break at;
                    }
                    from = at + close.len();
                };
                let tag = &src[out.tags.last().unwrap().clone()];
                let lang = attribute(tag, b"lang").map(|v| v.to_ascii_lowercase());
                let kind = attribute(tag, b"type").map(|v| v.to_ascii_lowercase());
                let ts = matches!(lang.as_deref(), Some(b"ts" | b"typescript" | b"tsx"))
                    || flavor == Flavor::Astro;
                // Only a JavaScript or TypeScript body is read with the grammar;
                // a data block (`type="text/plain"`, JSON, templates) or another
                // language keeps every byte.
                let javascript = lang.as_deref().is_none_or(|l| {
                    matches!(
                        l,
                        b"js" | b"javascript" | b"jsx" | b"ts" | b"typescript" | b"tsx"
                    )
                }) && kind.as_deref().is_none_or(|t| {
                    matches!(
                        t,
                        b"" | b"module"
                            | b"text/javascript"
                            | b"application/javascript"
                            | b"text/ecmascript"
                            | b"application/ecmascript"
                            | b"text/typescript"
                            | b"application/typescript"
                    )
                });
                if name == "script" && flavor.html() && javascript {
                    if body_end > i {
                        out.scripts.push((i..body_end, ts));
                    }
                } else {
                    out.raw.push(i..body_end);
                }
                i = body_end;
            }
            continue;
        }
        match flavor {
            Flavor::Razor => {
                if rest.starts_with(b"@@") {
                    out.raw.push(i..i + 2);
                    i += 2;
                    continue;
                }
                if rest.starts_with(b"@*") {
                    let end = find(&rest[2..], b"*@")? + i + 4;
                    out.drops.push(i..end);
                    i = end;
                    continue;
                }
                if rest.starts_with(b"@{") || rest.starts_with(b"@(") {
                    let (open, close) = if rest[1] == b'{' {
                        (b'{', b'}')
                    } else {
                        (b'(', b')')
                    };
                    let end = balanced_end(src, i + 1, open, close)?;
                    razor_block(src, i..end, &mut out);
                    i = end;
                    continue;
                }
                if rest.first() == Some(&b'@') && rest.get(1).is_some_and(u8::is_ascii_alphabetic) {
                    // A Razor keyword runs to the end of its line, or through
                    // the braced block it opens on that line.
                    let line_end = rest
                        .iter()
                        .position(|&b| b == b'\n')
                        .map_or(src.len(), |p| i + p);
                    let mut j = i + 1;
                    let mut block = None;
                    while j < line_end {
                        match src[j] {
                            b'(' => j = balanced_end(src, j, b'(', b')')?,
                            b'"' => j = template_end(src, j)?,
                            b'{' => {
                                block = Some(balanced_end(src, j, b'{', b'}')?);
                                break;
                            }
                            _ => j += 1,
                        }
                    }
                    // C# style puts the block's brace on the next line.
                    if block.is_none() {
                        let k = line_end
                            + src[line_end..]
                                .iter()
                                .take_while(|b| b.is_ascii_whitespace())
                                .count();
                        if src.get(k) == Some(&b'{') {
                            block = Some(balanced_end(src, k, b'{', b'}')?);
                        }
                    }
                    let end = block.unwrap_or(line_end).max(j);
                    razor_block(src, i..end, &mut out);
                    i = end;
                    continue;
                }
            }
            Flavor::Blade => {
                if rest.starts_with(b"@{{") {
                    let end = find(&rest[3..], b"}}")? + i + 5;
                    out.raw.push(i..end);
                    i = end;
                    continue;
                }
                if rest.starts_with(b"{{--") {
                    let end = find(&rest[4..], b"--}}")? + i + 8;
                    out.drops.push(i..end);
                    i = end;
                    continue;
                }
                if let Some((open, close)) = [
                    (&b"{{"[..], &b"}}"[..]),
                    (b"{!!", b"!!}"),
                    (b"@php", b"@endphp"),
                    (b"@verbatim", b"@endverbatim"),
                ]
                .into_iter()
                .find(|(o, _)| rest.starts_with(o))
                {
                    let end = find(&rest[open.len()..], close)? + i + open.len() + close.len();
                    out.raw.push(i..end);
                    i = end;
                    continue;
                }
                if rest.first() == Some(&b'@') && rest.get(1).is_some_and(u8::is_ascii_alphabetic) {
                    let name = rest[1..]
                        .iter()
                        .take_while(|b| b.is_ascii_alphanumeric())
                        .count();
                    let mut end = i + 1 + name;
                    if src.get(end) == Some(&b'(') {
                        end = balanced_end(src, end, b'(', b')')?;
                    }
                    out.raw.push(i..end);
                    i = end;
                    continue;
                }
            }
            Flavor::Liquid => {
                if rest.starts_with(b"{%") {
                    let end = find(&rest[2..], b"%}")? + i + 4;
                    let inner = src[i + 2..end - 2]
                        .strip_prefix(b"-")
                        .unwrap_or(&src[i + 2..end - 2])
                        .trim_ascii_start();
                    let word: Vec<u8> = inner
                        .iter()
                        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'#')
                        .copied()
                        .collect();
                    // `{%-` and `-%}` trim the whitespace around a tag, so a
                    // comment written with them still changes the output: the
                    // markers stay and the comment's text goes.
                    if word.first() == Some(&b'#') {
                        trimmed_comment(src, i..end, i..end, &mut out);
                        i = end;
                    } else if word == b"comment" || word == b"raw" {
                        let closing = if word == b"comment" {
                            "endcomment"
                        } else {
                            "endraw"
                        };
                        let close = liquid_tag(src, end, closing)?;
                        // A comment block holding another one: which end
                        // closes it differs between Liquid versions.
                        if word == b"comment" && liquid_tag(&src[..close], end, "comment").is_some()
                        {
                            return None;
                        }
                        let end_tag_start =
                            src[..close].iter().rposition(|&b| b == b'{').unwrap_or(i);
                        if word == b"comment" {
                            trimmed_comment(src, i..end, end_tag_start..close, &mut out);
                        } else {
                            out.raw.push(i..close);
                        }
                        i = close;
                    } else {
                        out.raw.push(i..end);
                        i = end;
                    }
                    continue;
                }
                if rest.starts_with(b"{{") {
                    let end = find(&rest[2..], b"}}")? + i + 4;
                    out.raw.push(i..end);
                    i = end;
                    continue;
                }
            }
            Flavor::Vue => {
                if rest.starts_with(b"{{") {
                    let end = find(&rest[2..], b"}}")? + i + 4;
                    out.raw.push(i..end);
                    i = end;
                    continue;
                }
            }
            Flavor::Svelte | Flavor::Astro => {
                if rest[0] == b'{' {
                    // Svelte block tags (`{#if}`, `{:else}`, `{/each}`,
                    // `{@html}`) open with a sigil, not a JavaScript value.
                    let block_tag = flavor == Flavor::Svelte
                        && matches!(rest.get(1), Some(b'#' | b':' | b'/' | b'@'));
                    // `{/` closes a block only before a block keyword; any
                    // other `{/` (a regex?) is not read with certainty.
                    if block_tag && rest[1] == b'/' {
                        let word: Vec<u8> = rest[2..]
                            .iter()
                            .take_while(|b| b.is_ascii_alphabetic())
                            .copied()
                            .collect();
                        if ![&b"if"[..], b"each", b"await", b"key", b"snippet"]
                            .contains(&word.as_slice())
                        {
                            return None;
                        }
                    }
                    let end = if block_tag {
                        // Past the sigil and keyword (and `else if`), the
                        // rest of a block tag is a JavaScript expression.
                        let mut k = i + 2;
                        for _ in 0..2 {
                            k += src[k..]
                                .iter()
                                .take_while(|b| b.is_ascii_alphabetic())
                                .count();
                            k += src[k..]
                                .iter()
                                .take_while(|b| b.is_ascii_whitespace())
                                .count();
                            if !src[i + 2..k].starts_with(b"else") || !src[k..].starts_with(b"if") {
                                break;
                            }
                        }
                        balanced_from(src, k, 1, b'{', b'}', 0, true)?
                    } else {
                        js_expression_end(src, i)?
                    };
                    out.raw.push(i..end);
                    i = end;
                    continue;
                }
            }
            Flavor::Xml => {}
        }
        i += 1;
    }
    out.drops = out.drops.into_iter().map(|r| own_line(src, r)).collect();
    Some(out)
}

// A Liquid comment from `open` (its opening tag) to `close` (its closing
// tag, the same range for an inline `{% # %}`): a `{%-` or `-%}` trim marker
// changes the whitespace around the tag, so each marker stays as content,
// and everything else in the comment is dropped.
fn trimmed_comment(src: &[u8], open: Range<usize>, close: Range<usize>, out: &mut Scan) {
    let mut kept = Vec::new();
    if src[open.start..].starts_with(b"{%-") {
        kept.push(open.start..open.start + 3);
    }
    if src[..close.end].ends_with(b"-%}")
        && close.end - 3 >= kept.last().map_or(0, |k: &Range<usize>| k.end)
    {
        kept.push(close.end - 3..close.end);
    }
    let mut at = open.start;
    for k in kept {
        if k.start > at {
            out.drops.push(at..k.start);
        }
        out.raw.push(k.clone());
        at = k.end;
    }
    if close.end > at {
        out.drops.push(at..close.end);
    }
}

// The end of the `{% <name> %}` tag (with optional `-` trim markers) after
// `from`, or None.
fn liquid_tag(src: &[u8], from: usize, name: &str) -> Option<usize> {
    let mut at = from;
    loop {
        let open = find(&src[at..], b"{%")? + at;
        let end = find(&src[open + 2..], b"%}")? + open + 4;
        let inner = src[open + 2..end - 2]
            .strip_prefix(b"-")
            .unwrap_or(&src[open + 2..end - 2])
            .trim_ascii();
        let inner = inner.strip_suffix(b"-").unwrap_or(inner).trim_ascii();
        if inner == name.as_bytes() {
            return Some(end);
        }
        at = end;
    }
}

// A Razor code region is kept byte for byte, except Razor comments in it
// that lie outside its C# literals and comments.
fn razor_block(src: &[u8], block: Range<usize>, out: &mut Scan) {
    let mut j = block.start;
    let mut kept = block.start;
    while j < block.end {
        let rest = &src[j..block.end];
        if rest.starts_with(b"//") {
            j += rest.iter().position(|&c| c == b'\n').unwrap_or(rest.len());
        } else if rest.starts_with(b"/*") {
            j += find(&rest[2..], b"*/").map_or(rest.len(), |p| p + 4);
        } else if rest[0] == b'"' {
            j = template_end(src, j).unwrap_or(block.end).min(block.end);
        } else if rest[0] == b'\'' {
            j = quoted_end(src, j).unwrap_or(j + 1).min(block.end);
        } else if rest.starts_with(b"@*") {
            match find(&rest[2..], b"*@") {
                Some(p) => {
                    out.raw.push(kept..j);
                    out.drops.push(j..j + p + 4);
                    j += p + 4;
                    kept = j;
                }
                None => j = block.end,
            }
        } else {
            j += 1;
        }
    }
    out.raw.push(kept..block.end);
}

// A comment alone on its line takes the whole line, newline included, so
// adding or removing it leaves the surrounding text identical.
fn own_line(src: &[u8], r: Range<usize>) -> Range<usize> {
    let line_start = src[..r.start]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |p| p + 1);
    let line_end = src[r.end..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(src.len(), |p| r.end + p);
    let blank = |s: &[u8]| s.iter().all(|b| b == &b' ' || b == &b'\t' || b == &b'\r');
    if blank(&src[line_start..r.start]) && blank(&src[r.end..line_end]) {
        line_start..(line_end + 1).min(src.len())
    } else {
        r
    }
}
