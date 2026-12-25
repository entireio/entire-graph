//! Comment scanning for markup and template languages. It finds the comments
//! that may be dropped, the regions whose text must be kept byte for byte
//! (attribute values, code blocks, raw-text elements, CDATA), the script
//! regions a grammar can key, and the tags whose inner whitespace only
//! separates attributes. It reads exactly the constructs it models: markup,
//! comments, CDATA, raw-text elements, script elements (handed to a grammar),
//! Blade, Liquid and Vue interpolations (which end at their first closer), and
//! Razor and Svelte or Astro code only when it is plain (simple literals,
//! balanced brackets, no comment; in JavaScript no `/`). Anything else, and
//! anything unterminated, makes the whole scan fail, so the file's
//! definitions are compared by their bytes.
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

// The end of a simple literal opened by the quote at `at`: one line, no
// backslash, no bracket and no `@`, so every reading of the code around it
// (the template engine's, the language's) agrees where it ends. None for any
// other literal, which is not modelled.
fn simple_literal_end(src: &[u8], at: usize) -> Option<usize> {
    let quote = src[at];
    let mut j = at + 1;
    while j < src.len() {
        match src[j] {
            b if b == quote => return Some(j + 1),
            b'\\' | b'\n' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'@' | b'`' => return None,
            _ => j += 1,
        }
    }
    None
}

// The end of plain code that opened with the bracket at `at` and closes at
// its matching bracket. Plain code holds only simple literals, balanced
// brackets and no comment, backtick or backslash; with `script` (JavaScript)
// also no `/` at all, since a regex and a division read differently, and no
// nested braces. Code holding anything else is not modelled: None.
fn plain_code_end(src: &[u8], at: usize, script: bool) -> Option<usize> {
    plain_code_end_from(src, at, script, None)
}

// `plain_code_end`, reading the byte at `sigil` (a Svelte block tag's `#`,
// `:` or `@`) as a space.
fn plain_code_end_from(src: &[u8], at: usize, script: bool, sigil: Option<usize>) -> Option<usize> {
    let mut open: Vec<u8> = Vec::new();
    let mut j = at;
    while j < src.len() {
        let b = if Some(j) == sigil { b' ' } else { src[j] };
        match b {
            b'"' | b'\'' => {
                j = simple_literal_end(src, j)?;
                continue;
            }
            b'`' | b'\\' => return None,
            b'/' if script => return None,
            b'/' if matches!(src.get(j + 1), Some(b'/' | b'*')) => return None,
            b'@' if j > at => return None,
            b'{' if script && j > at => return None,
            b'(' => open.push(b')'),
            b'[' => open.push(b']'),
            b'{' => open.push(b'}'),
            b')' | b']' | b'}' => {
                if open.pop()? != b {
                    return None;
                }
                if open.is_empty() {
                    return Some(j + 1);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

// A Svelte or Astro `{...}` expression or block tag (`{#if x}`, `{/if}`,
// `{@html x}`, `{:else}`), read only when its code is plain.
fn expression_end(src: &[u8], at: usize) -> Option<usize> {
    let rest = &src[at..];
    // `{/if}` closes a block; any other `{/` opens a regex.
    if rest.starts_with(b"{/") {
        let word = rest[2..]
            .iter()
            .take_while(|b| b.is_ascii_alphabetic())
            .count();
        let keyword =
            [&b"if"[..], b"each", b"await", b"key", b"snippet"].contains(&&rest[2..2 + word]);
        return (keyword && rest.get(2 + word) == Some(&b'}')).then_some(at + 3 + word);
    }
    if !matches!(rest.get(1), Some(b'#' | b':' | b'@')) {
        return plain_code_end(src, at, true);
    }
    // The sigil is not code.
    plain_code_end_from(src, at, true, Some(at + 1))
}

// Razor keywords that open control flow or markup blocks, whose mix of C#
// and markup is not modelled.
const RAZOR_CONTROL: &[&str] = &[
    "if", "else", "for", "foreach", "while", "do", "switch", "try", "catch", "finally", "using",
    "lock", "section", "helper", "await", "case", "default",
];

// Razor directives that run to their line end.
const RAZOR_DIRECTIVES: &[&str] = &[
    "model",
    "inherits",
    "inject",
    "page",
    "layout",
    "implements",
    "namespace",
    "addTagHelper",
    "removeTagHelper",
    "tagHelperPrefix",
    "attribute",
    "preservewhitespace",
    "rendermode",
    "typeparam",
];

// A Razor `@{ }`, `@code { }` or `@functions { }` block from its brace at
// `at`: plain C# whose `@* *@` comments are dropped. A literal other than a
// simple one, a C# comment, markup (`<`) or another Razor transition in it is
// not modelled.
fn razor_block_end(src: &[u8], at: usize, drops: &mut Vec<Range<usize>>) -> Option<usize> {
    let mut depth = 0usize;
    let mut j = at;
    while j < src.len() {
        match src[j] {
            b'@' if src[j..].starts_with(b"@*") => {
                let end = find(&src[j + 2..], b"*@")? + j + 4;
                drops.push(j..end);
                j = end;
                continue;
            }
            b'"' | b'\'' => {
                j = simple_literal_end(src, j)?;
                continue;
            }
            b'@' | b'<' | b'`' | b'\\' => return None,
            b'/' if matches!(src.get(j + 1), Some(b'/' | b'*')) => return None,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(j + 1);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

// The template construct that starts at `at`, if any: Ok(None) when none
// does, Ok(Some(end)) after recording its regions, and None when it is not
// modelled exactly, so the file gets no keys. Blade, Liquid and Vue
// interpolations end at their first closer whatever they hold, as their
// engines read them, and are kept byte for byte; Razor and Svelte or Astro
// code is read by its language, so only plain code is modelled. `in_tag`
// marks a position inside a tag, where Vue reads no interpolation.
fn template(
    flavor: Flavor,
    src: &[u8],
    at: usize,
    in_tag: bool,
    out: &mut Scan,
) -> Option<Option<usize>> {
    let rest = &src[at..];
    let raw = |out: &mut Scan, end: usize| {
        out.raw.push(at..end);
        Some(Some(end))
    };
    let closed =
        |open: usize, close: &[u8]| find(&rest[open..], close).map(|p| at + open + p + close.len());
    match flavor {
        Flavor::Razor if rest.starts_with(b"@") => {
            // `user@example.com` is text.
            if at > 0 && src[at - 1].is_ascii_alphanumeric() {
                return Some(None);
            }
            if rest.starts_with(b"@@") {
                return raw(out, at + 2);
            }
            if rest.starts_with(b"@*") {
                let end = closed(2, b"*@")?;
                out.drops.push(at..end);
                return Some(Some(end));
            }
            if rest.starts_with(b"@{") {
                let mut drops = Vec::new();
                let end = razor_block_end(src, at + 1, &mut drops)?;
                return block(out, at, end, drops);
            }
            if rest.starts_with(b"@(") {
                let end = plain_code_end(src, at + 1, false)?;
                return raw(out, end);
            }
            let word = rest[1..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count();
            if word == 0 || !(rest[1].is_ascii_alphabetic() || rest[1] == b'_') {
                return Some(None);
            }
            let name = std::str::from_utf8(&rest[1..1 + word]).ok()?;
            if name == "functions" || name == "code" {
                let brace = at
                    + 1
                    + word
                    + rest[1 + word..]
                        .iter()
                        .take_while(|b| b.is_ascii_whitespace())
                        .count();
                if src.get(brace) != Some(&b'{') {
                    return None;
                }
                let mut drops = Vec::new();
                let end = razor_block_end(src, brace, &mut drops)?;
                return block(out, at, end, drops);
            }
            if RAZOR_CONTROL.contains(&name) {
                return None;
            }
            if RAZOR_DIRECTIVES.contains(&name) {
                let end = rest
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(src.len(), |p| at + p);
                let line = &src[at..end];
                if line.iter().any(|b| matches!(b, b'{' | b'`' | b'\\'))
                    || line.windows(2).any(|w| w == b"//" || w == b"/*")
                {
                    return None;
                }
                return raw(out, end);
            }
            // An implicit expression: names joined by `.`, with bracketed
            // arguments and indexes, all plain.
            let mut end = at + 1 + word;
            loop {
                match src.get(end) {
                    Some(b'(' | b'[') => end = plain_code_end(src, end, false)?,
                    // `?.`, `?[` and `!.` continue an expression in Razor;
                    // they are not modelled.
                    Some(b'?' | b'!') if matches!(src.get(end + 1), Some(b'.' | b'[')) => {
                        return None
                    }
                    Some(b'.')
                        if src
                            .get(end + 1)
                            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_') =>
                    {
                        end += 1 + src[end + 1..]
                            .iter()
                            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                            .count();
                    }
                    _ => break,
                }
            }
            raw(out, end)
        }
        Flavor::Blade => {
            if rest.starts_with(b"@{{") {
                return raw(out, closed(3, b"}}")?);
            }
            if rest.starts_with(b"{{--") {
                let end = closed(4, b"--}}")?;
                out.drops.push(at..end);
                return Some(Some(end));
            }
            if rest.starts_with(b"{{") {
                return raw(out, closed(2, b"}}")?);
            }
            if rest.starts_with(b"{!!") {
                return raw(out, closed(3, b"!!}")?);
            }
            if rest.starts_with(b"@") && rest.get(1).is_some_and(u8::is_ascii_alphabetic) {
                let word = rest[1..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                    .count();
                let name = &rest[1..1 + word];
                let after = at + 1 + word;
                if name == b"verbatim" {
                    return raw(out, closed(1 + word, b"@endverbatim")?);
                }
                let paren = after
                    + src[after..]
                        .iter()
                        .take_while(|b| **b == b' ' || **b == b'\t')
                        .count();
                if src.get(paren) == Some(&b'(') {
                    return raw(out, plain_code_end(src, paren, false)?);
                }
                if name == b"php" {
                    return raw(out, closed(1 + word, b"@endphp")?);
                }
                return raw(out, after);
            }
            Some(None)
        }
        Flavor::Liquid => {
            if rest.starts_with(b"{%") {
                let end = closed(2, b"%}")?;
                let inner = src[at + 2..end - 2]
                    .strip_prefix(b"-")
                    .unwrap_or(&src[at + 2..end - 2])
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
                    trimmed_comment(src, at..end, at..end, out);
                    return Some(Some(end));
                }
                if word == b"comment" || word == b"raw" {
                    let closing = if word == b"comment" {
                        "endcomment"
                    } else {
                        "endraw"
                    };
                    let close = liquid_tag(src, end, closing)?;
                    // A comment block holding another one: which end closes
                    // it differs between Liquid versions.
                    if word == b"comment" && liquid_tag(&src[..close], end, "comment").is_some() {
                        return None;
                    }
                    let end_tag_start = src[..close].iter().rposition(|&b| b == b'{').unwrap_or(at);
                    if word == b"comment" {
                        trimmed_comment(src, at..end, end_tag_start..close, out);
                    } else {
                        out.raw.push(at..close);
                    }
                    return Some(Some(close));
                }
                return raw(out, end);
            }
            if rest.starts_with(b"{{") {
                return raw(out, closed(2, b"}}")?);
            }
            Some(None)
        }
        Flavor::Vue if !in_tag && rest.starts_with(b"{{") => raw(out, closed(2, b"}}")?),
        Flavor::Svelte | Flavor::Astro if rest.starts_with(b"{") => {
            raw(out, expression_end(src, at)?)
        }
        _ => Some(None),
    }
}

// A Razor code block `at..end` kept byte for byte, except its `@* *@`
// comments.
fn block(out: &mut Scan, at: usize, end: usize, drops: Vec<Range<usize>>) -> Option<Option<usize>> {
    let mut kept = at;
    for d in drops {
        if d.start > kept {
            out.raw.push(kept..d.start);
        }
        kept = d.end;
        out.drops.push(d);
    }
    if end > kept {
        out.raw.push(kept..end);
    }
    Some(Some(end))
}

// The end of a tag that opened at `at` (`<name ...>`). Template code is read
// first, inside quoted values too, as the template engine does; quoted
// values are kept byte for byte.
fn tag_end(src: &[u8], at: usize, flavor: Flavor, out: &mut Scan) -> Option<usize> {
    let mut j = at + 1;
    // The open quote and where the value's current piece starts.
    let mut quote: Option<(u8, usize)> = None;
    while j < src.len() {
        if flavor != Flavor::Xml {
            let recorded = out.raw.len();
            if let Some(end) = template(flavor, src, j, true, out)? {
                if let Some((q, start)) = quote {
                    // The value's text before the template code comes first.
                    if start < j {
                        out.raw.insert(recorded, start..j);
                    }
                    quote = Some((q, end));
                }
                j = end;
                continue;
            }
        }
        let b = src[j];
        match quote {
            Some((q, start)) => {
                if b == q {
                    out.raw.push(start..j + 1);
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some((b, j)),
                b'>' => return Some(j + 1),
                b'<' => return None,
                _ => {}
            },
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
            k = expression_end(tag, k).unwrap_or(tag.len());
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
                let end = expression_end(tag, k);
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
            let end = tag_end(src, i, flavor, &mut out)?;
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
                // In Razor, Blade and Liquid the engine runs template code
                // before the browser sees the element, so the code may hold
                // the end tag: a body with template code is not modelled.
                let body = &src[i..body_end];
                let templated = match flavor {
                    Flavor::Razor => body.contains(&b'@'),
                    Flavor::Blade => {
                        body.contains(&b'@')
                            || find(body, b"{{").is_some()
                            || find(body, b"{!!").is_some()
                    }
                    Flavor::Liquid => find(body, b"{{").is_some() || find(body, b"{%").is_some(),
                    _ => false,
                };
                if templated {
                    return None;
                }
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
        if let Some(end) = template(flavor, src, i, false, &mut out)? {
            i = end;
            continue;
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

// A comment alone on its line takes the whole line, newline included, so
// adding or removing it leaves the surrounding text identical.
fn own_line(src: &[u8], r: Range<usize>) -> Range<usize> {
    // Only the blank runs beside the comment are read, so many comments on
    // one long line cost linear time.
    let blank = |b: &&u8| matches!(b, b' ' | b'\t' | b'\r');
    let line_start = r.start - src[..r.start].iter().rev().take_while(blank).count();
    let line_end = r.end + src[r.end..].iter().take_while(blank).count();
    let starts_line = line_start == 0 || src[line_start - 1] == b'\n';
    let ends_line = line_end == src.len() || src[line_end] == b'\n';
    if starts_line && ends_line {
        line_start..(line_end + 1).min(src.len())
    } else {
        r
    }
}
