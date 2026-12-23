//! Only named references and Razor member blocks are executable here.
//! Keep offsets in the original file, including when restoring cached symbols.
use super::*;
use std::ops::Range;

pub(crate) enum Site<'a> {
    Code(Range<usize>),
    Using(&'a str),
    Type(&'a str, &'a str),
    Component(&'a str),
    View(&'a str),
    Snippet(&'a str),
    Section(&'a str),
}

fn after(text: &str, end: &str) -> usize {
    text.find(end).map_or(text.len(), |i| i + end.len())
}

// A Razor inline template is a C# expression, but its body is markup.
// Consume nested elements with the same name before resuming C# scanning.
fn fragment(text: &str) -> Option<usize> {
    let markup = text.strip_prefix('@')?;
    let (name, attrs, mut pos) = vue::tag(markup, 0)?;
    if attrs.trim_end().ends_with('/') {
        return Some(pos + 1);
    }
    let close = format!("</{name}>");
    let mut depth = 1;
    while let Some(next) = markup[pos..].find('<') {
        pos += next;
        let rest = &markup[pos..];
        if rest.starts_with("<!--") {
            pos = vue::comment(markup, pos);
        } else if rest.starts_with(&close) {
            depth -= 1;
            pos += close.len();
            if depth == 0 {
                return Some(pos + 1);
            }
        } else if let Some((child, attrs, end)) = vue::tag(markup, pos) {
            if name == child && !attrs.trim_end().ends_with('/') {
                depth += 1;
            }
            pos = end;
        } else {
            pos += 1;
        }
    }
    None
}

// Braces inside C# strings and comments are not block boundaries.
fn trivia(text: &str) -> Option<usize> {
    if let Some(rest) = text.strip_prefix("@*") {
        return Some(2 + after(rest, "*@"));
    }
    if text.starts_with("@<") {
        return fragment(text);
    }
    if text.starts_with('\'') {
        // Only consume complete character literals. An apostrophe in
        // Razor markup (e.g. Don't) must not swallow a closing brace.
        return re!(r"^'(?:[^'\\\r\n]|\\(?:u[\da-fA-F]{4}|U[\da-fA-F]{8}|x[\da-fA-F]{1,4}|.))'")
            .find(text)
            .map(|m| m.end());
    }
    if text.starts_with("//") {
        return Some(after(text, "\n"));
    }
    if let Some(rest) = text.strip_prefix("/*") {
        return Some(2 + after(rest, "*/"));
    }
    if text.starts_with("\"\"\"") {
        let n = text.bytes().take_while(|&b| b == b'"').count();
        return Some(n + after(&text[n..], &text[..n]));
    }
    let verbatim = text.starts_with("@\"") || text.starts_with("@$\"");
    let start = if verbatim { text.find('"')? } else { 0 };
    let quote = text.as_bytes()[start];
    if quote != b'"' {
        return None;
    }
    let mut i = start + 1;
    while i < text.len() {
        let b = text.as_bytes()[i];
        i += 1;
        if !verbatim && b == b'\n' {
            return None;
        }
        if b == quote {
            if !verbatim || text.as_bytes().get(i) != Some(&quote) {
                return Some(i);
            }
            i += 1;
        } else if b == b'\\' && !verbatim {
            i += 1;
        }
    }
    Some(text.len())
}

// Preserve offsets while removing Razor comments and replacing inline
// markup with a placeholder expression. For resolution, also hide C#
// comments and literals, including verbatim and raw multiline strings.
fn mask_csharp(text: &str, calls: bool) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    let mut i = 0;
    while let Some(next) = text[i..].find(['\'', '"', '/', '@']) {
        i += next;
        let Some(n) = trivia(&text[i..]) else {
            i += 1;
            continue;
        };
        let markup = text[i..].starts_with("@<");
        if calls || markup || text[i..].starts_with("@*") {
            for b in &mut bytes[i..i + n] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            if markup {
                bytes[i] = b'0';
            }
        }
        i += n;
    }
    bytes
}

pub(crate) fn member_code(text: &str) -> String {
    String::from_utf8(mask_csharp(text, true)).unwrap()
}

fn block_end(text: &str, mut i: usize) -> usize {
    let (open, close) = if text.as_bytes()[i - 1] == b'(' {
        ('(', ')')
    } else if text.as_bytes()[i - 1] == b'[' {
        ('[', ']')
    } else {
        ('{', '}')
    };
    let mut depth = 1;
    while let Some(next) = text[i..].find([open, close, '\'', '"', '/', '@']) {
        i += next;
        if let Some(n) = trivia(&text[i..]) {
            i += n;
            continue;
        }
        match text.as_bytes()[i] as char {
            c if c == open => depth += 1,
            c if c == close && depth == 1 => return i,
            c if c == close => depth -= 1,
            _ => (),
        }
        i += 1;
    }
    text.len()
}

// Skip only the expression. In particular a control-flow header can be
// followed by a block of real component markup that still needs scanning.
fn implicit_expression(s: &str) -> usize {
    if let Some(line) = re!(r"^@(?:inherits|implements|typeparam)\b[^\n]*").find(s) {
        return line.end();
    }
    let Some(first) = re!(r"^@(?:await[ \t]+)?\w+").find(s) else {
        return 1;
    };
    let mut i = first.end();
    loop {
        let tail = &s[i..];
        if let Some(member) = re!(r"^\??\.\w+").find(tail) {
            i += member.end();
        } else if let Some(open) = re!(r"^[ \t]*(?:<[\w.?,<>\[\] \t]+>[ \t]*)?[(\[]").find(tail) {
            i = (block_end(s, i + open.end()) + 1).min(s.len());
        } else {
            return i;
        }
    }
}

pub(crate) fn scan<'a>(lang: &str, text: &'a str, mut visit: impl FnMut(usize, Site<'a>)) {
    if lang == "Liquid" {
        return liquid(text, visit);
    }
    let razor = lang == "Razor";
    // HTML comments and raw text suppress component tags. Blade still
    // evaluates server-side directives in those regions.
    let mut suppress_tags_until = 0;
    let mut pos = 0;
    while let Some(next) = text[pos..].find(['<', '@', '{']) {
        pos += next;
        let s = &text[pos..];
        if pos < suppress_tags_until && s.starts_with('<') {
            pos += 1;
        } else if s.starts_with("<!--") {
            suppress_tags_until = vue::comment(text, pos);
            pos = if razor { suppress_tags_until } else { pos + 4 };
        } else if s.starts_with("@@") {
            pos += 2;
        } else if s.starts_with('<') {
            let Some(tag) =
                re!(r#"^<([A-Za-z][\w.-]*)(?:\s+(?:[^<>"']|"[^"]*"|'[^']*')*)?/?>"#).captures(s)
            else {
                pos += 1;
                continue;
            };
            let name = tag.get(1).unwrap().as_str();
            let end = pos + tag.get(0).unwrap().end();
            if razor && name.as_bytes()[0].is_ascii_uppercase() {
                visit(pos, Site::Component(name));
            } else if !razor {
                if let Some(name) = name.strip_prefix("x-") {
                    visit(pos, Site::Component(name));
                }
            }
            pos = end;
            if vue::raw_text(name) && !tag[0].ends_with("/>") {
                suppress_tags_until = vue::raw_text_end(text, name, end);
                if razor {
                    pos = suppress_tags_until;
                }
            }
        } else if razor {
            if let Some(rest) = s.strip_prefix("@*") {
                pos += 2 + after(rest, "*@");
            } else if s.starts_with("@(") || s.starts_with("@{") {
                pos = (block_end(text, pos + 2) + 1).min(text.len());
            } else if let Some(open) = re!(r"^@(?:code|functions)\s*\{").find(s) {
                let start = pos + open.end();
                let end = block_end(text, start);
                visit(pos, Site::Code(start..end));
                pos = (end + 1).min(text.len());
            } else if let Some(d) =
                re!(r"^@(using|inject|model)[ \t]+([\w.]+)(?:<[^>\n]*>)?(?:[ \t]+(\w+))?")
                    .captures(s)
            {
                let target = d.get(2).unwrap().as_str();
                match &d[1] {
                    "using" => visit(pos, Site::Using(target)),
                    "model" => visit(pos, Site::Type(target, "Model")),
                    _ => {
                        if let Some(name) = d.get(3) {
                            visit(pos, Site::Type(target, name.as_str()));
                        }
                    }
                }
                pos += d.get(0).unwrap().end();
            } else {
                pos += implicit_expression(s);
            }
        } else if let Some(rest) = s.strip_prefix("{{--") {
            pos += 4 + after(rest, "--}}");
        } else if let Some(rest) = s
            .strip_prefix("@php")
            .filter(|r| r.starts_with(char::is_whitespace) && !r.trim_start().starts_with('('))
        {
            pos += 4 + after(rest, "@endphp");
        } else if let Some(rest) = s.strip_prefix("@verbatim") {
            pos += 9 + after(rest, "@endverbatim");
        } else if let Some(rest) = s.strip_prefix("{{") {
            pos += 2 + after(rest, "}}");
        } else if let Some(rest) = s.strip_prefix("{!!") {
            pos += 3 + after(rest, "!!}");
        } else if let Some(d) =
            re!(r#"^@(?:extends|include|component)\s*\(\s*(?:'([\w./-]+)'|"([\w./-]+)")\s*[,)]"#)
                .captures(s)
        {
            visit(pos, Site::View(d.get(1).or(d.get(2)).unwrap().as_str()));
            pos += d.get(0).unwrap().end();
        } else {
            pos += 1;
        }
    }
}

fn liquid<'a>(text: &'a str, mut visit: impl FnMut(usize, Site<'a>)) {
    let mut skip = None;
    for tag in re!(r"(?s)\{\{.*?\}\}|\{%\-?(.*?)\-?%\}").captures_iter(text) {
        let Some(body) = tag.get(1) else { continue };
        let body = body.as_str().trim();
        if let Some(end) = skip {
            if body == end {
                skip = None;
            }
            continue;
        }
        match body {
            "comment" => skip = Some("endcomment"),
            "raw" => skip = Some("endraw"),
            _ => {
                if let Some(d) =
                    re!(r#"^(render|include|section)\s+(?:'([\w./-]+)'|"([\w./-]+)")(?:\s|,|$)"#)
                        .captures(body)
                {
                    let name = d.get(2).or(d.get(3)).unwrap().as_str();
                    let site = if &d[1] == "section" {
                        Site::Section(name)
                    } else {
                        Site::Snippet(name)
                    };
                    visit(tag.get(0).unwrap().start(), site);
                }
            }
        }
    }
}

pub(super) fn razor(path: &str, text: &str, document: Entity) -> Parsed {
    let mut blocks = Vec::new();
    scan("Razor", text, |_, site| {
        if let Site::Code(range) = site {
            blocks.push(range);
        }
    });
    let mut parsed = Parsed::default();
    if !blocks.is_empty() {
        let prefix = b"class __Razor {\n";
        let mut source = prefix.to_vec();
        source.extend(text.bytes().map(|b| if b == b'\n' { b } else { b' ' }));
        for range in blocks {
            let block = &text[range.clone()];
            let dest = &mut source[prefix.len()..][range.clone()];
            if block.contains("@<") || block.contains("@*") {
                dest.copy_from_slice(&mask_csharp(block, false));
            } else {
                dest.copy_from_slice(block.as_bytes());
            }
            // Leave an unmatched outer brace visible to tree-sitter.
            if range.end == text.len() {
                source[prefix.len() + range.start - 1] = b'{';
            }
        }
        source.extend_from_slice(b"\n}");
        parsed = crate::syntax::razor_members(path, &source);
        parsed.entities.retain_mut(|entity| {
            let Some(member) = entity.name.strip_prefix("__Razor.") else {
                return false;
            };
            entity.name = format!("{}.{member}", document.name);
            true
        });
    }
    parsed.entities.insert(0, document);
    parsed
}
