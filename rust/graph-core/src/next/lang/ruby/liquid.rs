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

// In a repository with multiple Shopify themes a partial is relative to
// the caller's theme, even when its name is shared with other themes.
// Keep custom loader layouts on the existing unscoped lookup.
pub(crate) fn liquid_theme_key(caller: &str, key: &str) -> Option<String> {
    let mut parent = caller;
    while let Some((dir, _)) = parent.rsplit_once('/') {
        let (root, folder) = dir
            .rsplit_once('/')
            .map_or(("", dir), |(r, f)| (&dir[..r.len() + 1], f));
        if matches!(
            folder,
            "layout" | "templates" | "sections" | "snippets" | "blocks"
        ) {
            return Some(format!("liquid/{root}{key}"));
        }
        parent = dir;
    }
    None
}

#[test]
fn liquid_templates_resolve_inside_their_own_theme() {
    let key = "snippets/menu";
    for caller in [
        "a/templates/customers/account.liquid",
        "a/layout/theme.liquid",
        "a/snippets/breadcrumbs.liquid",
    ] {
        assert_eq!(
            liquid_theme_key(caller, key).as_deref(),
            Some("liquid/a/snippets/menu")
        );
    }
    assert_eq!(
        liquid_theme_key("sections/main.liquid", key).as_deref(),
        Some("liquid/snippets/menu")
    );
    assert_eq!(
        liquid_theme_key("custom/templates-old/main.liquid", key),
        None
    );
}
