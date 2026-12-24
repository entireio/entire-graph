//! Change tokens for Markdown. Every byte is content, whitespace included
//! (indentation nests lists and code, two trailing spaces break a line), so
//! a whitespace edit is reported. The one thing left out is the text of an
//! HTML comment that forms its own HTML block: such a comment becomes one
//! placeholder, so editing its words changes no key while adding, removing
//! or moving it still does. A comment is read that way only where this
//! reader is sure of the block structure around it; anywhere else, and in
//! inline code spans, fences and front matter, `<!--` is ordinary text.
use std::ops::Range;

// A comment's placeholder. Byte 4 does not occur in Markdown text.
const COMMENT: &[u8] = b"\x04<!---->";

// Files read as plain CommonMark. MDX, Quarto and R Markdown read comments
// and code their own way.
const EXTENSIONS: &[&str] = &[".md", ".markdown", ".mdown", ".mkd", ".mkdn", ".mdwn"];

// Elements whose content HTML reads as text, so a `<!--` inside one is shown
// rather than hidden (`pre` also opens an HTML block that blank lines do not
// end).
const RAW_TEXT: &[&str] = &[
    "script",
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
];

/// The file's tokens in source order: each run of spaces, tabs and carriage
/// returns, each other run of bytes up to whitespace, each line feed, and
/// one placeholder per left-out comment. None when the source is not UTF-8.
pub(super) fn tokens(path: &str, src: &[u8]) -> Option<Vec<(Range<usize>, Vec<u8>)>> {
    std::str::from_utf8(src).ok()?;
    let comments = comments(path, src).unwrap_or_default();
    let mut comments = comments.into_iter().peekable();
    let space = |b: u8| matches!(b, b' ' | b'\t' | b'\r');
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        if let Some(comment) = comments.next_if(|c| c.start == i) {
            i = comment.end;
            out.push((comment, COMMENT.to_vec()));
            continue;
        }
        let stop = comments.peek().map_or(src.len(), |c| c.start);
        let mut end = i + 1;
        if src[i] != b'\n' {
            while end < stop && src[end] != b'\n' && space(src[end]) == space(src[i]) {
                end += 1;
            }
        }
        out.push((i..end, src[i..end].to_vec()));
        i = end;
    }
    Some(out)
}

fn contains(src: &[u8], needle: &[u8]) -> bool {
    src.windows(needle.len()).any(|w| w == needle)
}

fn blank(line: &[u8]) -> bool {
    line.iter().all(|b| matches!(b, b' ' | b'\t' | b'\r'))
}

// The line without the markers of the block quotes and list items it opens
// (`> `, `- `, `* `, `+ `, `1. `, `1) `) and without leading whitespace.
fn content(mut line: &[u8]) -> &[u8] {
    loop {
        let trimmed = line.trim_ascii_start();
        let gap = |rest: &[u8]| rest.first().is_none_or(|b| b.is_ascii_whitespace());
        let next = if let Some(rest) = trimmed.strip_prefix(b">") {
            rest
        } else if matches!(trimmed.first(), Some(b'-' | b'*' | b'+')) && gap(&trimmed[1..]) {
            &trimmed[1..]
        } else {
            let digits = trimmed.iter().take_while(|b| b.is_ascii_digit()).count();
            match trimmed.get(digits) {
                Some(b'.' | b')') if (1..=9).contains(&digits) && gap(&trimmed[digits + 1..]) => {
                    &trimmed[digits + 1..]
                }
                _ => return trimmed,
            }
        };
        line = next;
    }
}

// A fence opener: its character and length. A backtick fence's info string
// holds no backtick.
fn fence(text: &[u8]) -> Option<(u8, usize)> {
    let ch = *text.first().filter(|b| matches!(b, b'`' | b'~'))?;
    let n = text.iter().take_while(|&&b| b == ch).count();
    (n >= 3 && (ch == b'~' || !text[n..].contains(&b'`'))).then_some((ch, n))
}

// Whether `line` closes a fence of `n` or more `ch`.
fn closes(line: &[u8], (ch, n): (u8, usize)) -> bool {
    let indent = line.iter().take_while(|&&b| b == b' ').count();
    let run = line[indent..].iter().take_while(|&&b| b == ch).count();
    indent <= 3 && run >= n && blank(&line[indent + run..])
}

/// The comments left out of the keys, or None when the file holds a
/// construct that could make a comment text that renders. A comment is left
/// out only when it opens a line, after at most three spaces, and closes with
/// `-->` followed by nothing but whitespace; its text does not open with `>`
/// or `->`, end with `-`, or hold `--` (where HTML and CommonMark read its
/// end differently); a comment over several lines must also start at the
/// margin after a blank line, so no list item or table holds it. Comments a
/// tool reads (`<!-- markdownlint-disable -->`) stay content. The file must
/// open no other HTML block or raw-text element, hold no `$$` math, and every
/// fence must open at the margin, which keeps fences inside list items and
/// quotes, whose extent depends on indentation, out of the question.
fn comments(path: &str, src: &[u8]) -> Option<Vec<Range<usize>>> {
    let lower = path.to_ascii_lowercase();
    if !EXTENSIONS.iter().any(|e| lower.ends_with(e)) || !contains(src, b"<!--") {
        return None;
    }
    let lowered = src.to_ascii_lowercase();
    // A carriage return without a line feed also ends a line.
    let lone_cr =
        src.windows(2).any(|w| w[0] == b'\r' && w[1] != b'\n') || src.last() == Some(&b'\r');
    if lone_cr
        || contains(src, b"$$")
        || RAW_TEXT
            .iter()
            .any(|t| contains(&lowered, format!("<{t}").as_bytes()))
    {
        return None;
    }
    let mut lines = Vec::new();
    let mut at = 0;
    for line in src.split(|&b| b == b'\n') {
        lines.push(at..at + line.len());
        at += line.len() + 1;
    }
    let line = |k: usize| &src[lines[k].clone()];
    let mut found = Vec::new();
    let mut k = 0;
    let mut after_blank = true;
    // Front matter is data, not Markdown.
    let first = line(0).trim_ascii_end();
    if first == b"---" || first == b"+++" {
        let close = (1..lines.len()).find(|&j| {
            let text = line(j).trim_ascii_end();
            text == first || (first == b"---" && text == b"...")
        })?;
        k = close + 1;
        after_blank = false;
    }
    while k < lines.len() {
        let text = line(k);
        if blank(text) {
            after_blank = true;
            k += 1;
            continue;
        }
        if let Some(open) = fence(text) {
            k += 1;
            while k < lines.len() && !closes(line(k), open) {
                k += 1;
            }
            k += 1;
            after_blank = false;
            continue;
        }
        let inner = content(text);
        // A fence away from the margin may belong to a list item or quote.
        if fence(inner).is_some() {
            return None;
        }
        if inner.starts_with(b"<!--") {
            let start = lines[k].end - inner.len();
            let body = start + 4;
            let close = body + src[body..].windows(3).position(|w| w == b"-->")?;
            let end = close + 3;
            let last = k + src[start..end].iter().filter(|&&b| b == b'\n').count();
            let words = &src[body..close];
            let indent = start - lines[k].start;
            let multiline = last > k;
            let left_out = src[lines[k].start..start].iter().all(|&b| b == b' ')
                && indent <= 3
                && !(words.starts_with(b">") || words.starts_with(b"->"))
                && !words.ends_with(b"-")
                && !contains(words, b"--")
                && blank(&src[end..lines[last].end])
                && (!multiline || (indent == 0 && after_blank));
            if left_out {
                // Conditional comments (`<!--[if IE]>`), server-side includes
                // (`<!--#include`) and comments a tool reads stay content.
                let read_by_tool = words.starts_with(b"[")
                    || words.starts_with(b"#")
                    || super::tool_comment(words.trim_ascii());
                if !read_by_tool {
                    found.push(start..end);
                }
            } else if multiline {
                // A comment block whose extent this reader is unsure of.
                return None;
            }
            k = last + 1;
            after_blank = false;
            continue;
        }
        // Any other HTML block (`<div>`, `</p>`, `<?php`, `<!DOCTYPE`).
        if inner.first() == Some(&b'<')
            && inner
                .get(1)
                .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'?' | b'!'))
        {
            return None;
        }
        after_blank = false;
        k += 1;
    }
    Some(found)
}
