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

// Braces inside C# strings and comments are not block boundaries.
fn trivia(text: &str) -> Option<usize> {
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
    if !matches!(quote, b'\'' | b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < text.len() {
        let b = text.as_bytes()[i];
        i += 1;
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

fn block_end(text: &str, mut i: usize) -> usize {
    let (open, close) = if text.as_bytes()[i - 1] == b'(' {
        ('(', ')')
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

pub(crate) fn scan<'a>(lang: &str, text: &'a str, mut visit: impl FnMut(usize, Site<'a>)) {
    if lang == "Liquid" {
        return liquid(text, visit);
    }
    let razor = lang == "Razor";
    let mut pos = 0;
    while let Some(next) = text[pos..].find(['<', '@', '{']) {
        pos += next;
        let s = &text[pos..];
        if s.starts_with("<!--") {
            pos = vue::comment(text, pos);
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
            pos = if vue::raw_text(name) && !text[pos..end].ends_with("/>") {
                vue::raw_text_end(text, name, end)
            } else {
                end
            };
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
                pos += 1;
            }
        } else if let Some(rest) = s.strip_prefix("{{--") {
            pos += 4 + after(rest, "--}}");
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
            source[prefix.len()..][range.clone()].copy_from_slice(&text.as_bytes()[range.clone()]);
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
