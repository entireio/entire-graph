//! Static Liquid includes, snippets and sections.
use super::*;
pub(super) fn scan<'a>(text: &'a str, mut visit: impl FnMut(usize, Site<'a>)) {
    let mut pos = 0;
    while let Some(tag) = re!(r"(?s)\{\{.*?\}\}|\{%-?(.*?)-?%\}").captures_at(text, pos) {
        let Some(span) = tag.get(0) else {
            break;
        };
        pos = span.end();
        let Some(body) = tag.get(1) else { continue };
        let body = body.as_str().trim();
        // Literal openers like "{{" or "{%" inside a block must not swallow its end tag.
        let closing = match body {
            "raw" => Some(re!(r"\{%-?\s*endraw\s*-?%\}")),
            "comment" => Some(re!(r"\{%-?\s*endcomment\s*-?%\}")),
            _ => None,
        };
        if let Some(closing) = closing {
            let Some(end) = closing.find_at(text, pos) else {
                break;
            };
            pos = end.end();
            continue;
        }
        if let Some(d) =
            re!(r#"^(render|include|section)\s+(?:'([\w./-]+)'|"([\w./-]+)")(?:\s|,|$)"#)
                .captures(body)
        {
            let Some(name) = d.get(2).or(d.get(3)).map(|token| token.as_str()) else {
                continue;
            };
            let site = if &d[1] == "section" {
                Site::Section(name)
            } else {
                Site::Snippet(name)
            };
            visit(span.start(), site);
        }
    }
}
