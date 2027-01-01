//! Blade directives are evaluated even in tag attributes, raw HTML text
//! and HTML comments. Their PHP argument lists are opaque to the HTML scan.
use super::*;

// Start just after the opener. A closing parenthesis inside a nested call,
// PHP string or comment cannot end the outer directive.
fn php_end(text: &str, mut pos: usize, close: &str) -> usize {
    let mut depth = 0;
    while let Some(next) = text[pos..].find(['(', ')', '\'', '"', '`', '/', '#', '<', '?']) {
        pos += next;
        let tail = &text[pos..];
        if depth == 0 && tail.starts_with(close) {
            return pos + close.len();
        }
        if let Some(rest) = tail.strip_prefix("/*") {
            pos += 2 + after(rest, "*/");
        } else if tail.starts_with("//") || (tail.starts_with('#') && !tail.starts_with("#[")) {
            let end = tail.find(['\r', '\n']).unwrap_or(tail.len());
            if close == "?>" {
                if let Some(offset) = tail[..end].find("?>") {
                    return pos + offset + 2;
                }
            }
            pos += end;
        } else if let Some(open) =
            re!(r#"^<<<[ \t]*["']?([A-Za-z_]\w*)["']?[ \t]*\r?\n"#).captures(tail)
        {
            let label = &open[1];
            let Some(full) = open.get(0) else {
                break;
            };
            pos += full.end();
            for line in text[pos..].split_inclusive('\n') {
                let trimmed = line.trim_start();
                if trimmed.strip_prefix(label).is_some_and(|rest| {
                    !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                }) {
                    pos += line.len() - trimmed.len() + label.len();
                    break;
                }
                pos += line.len();
            }
        } else {
            let b = tail.as_bytes()[0];
            pos += 1;
            match b {
                b'\'' | b'"' | b'`' => {
                    while let Some(&c) = text.as_bytes().get(pos) {
                        pos += 1;
                        if c == b {
                            break;
                        }
                        if c == b'\\' && pos < text.len() {
                            pos += 1;
                        }
                    }
                }
                b'(' if close == ")" => depth += 1,
                b')' if depth > 0 => depth -= 1,
                _ => (),
            }
        }
    }
    text.len()
}

// Consume arguments even when the view is dynamic or the directive
// does not name a view. Blade-like text in PHP strings is inert.
fn directive<'a>(s: &'a str, extended: bool, mut view: impl FnMut(&'a str)) -> usize {
    if let Some(d) = re!(r"^@(@?\w+)\s*\(").captures(s) {
        let Some(full) = d.get(0) else {
            return 1;
        };
        let start = full.end();
        let args = &s[start..];
        // These directives compile to view lookups even when rendering
        // depends on the supplied condition or collection. Only step over
        // a simple condition whose comma cannot be nested in PHP syntax.
        let view_args = match &d[1] {
            "extends" | "include" | "component" => Some(args),
            "each" | "includeIf" | "includeIsolated" if extended => Some(args),
            "includeWhen" | "includeUnless" if extended => {
                re!(r"^\s*!?\s*(?:true|false|\$[a-zA-Z_]\w*(?:\s*\?\?\s*(?:true|false))?)\s*,")
                    .find(args)
                    .map(|condition| &args[condition.end()..])
            }
            _ => None,
        };
        if let Some(name) = view_args
            .and_then(|a| {
                re!(r#"^\s*(?:'((?:errors::)?[\w./-]+)'|"((?:errors::)?[\w./-]+)")\s*[,)]"#)
                    .captures(a)
            })
            .and_then(|m| m.get(1).or(m.get(2)))
        {
            if extended || !name.as_str().contains("::") {
                view(name.as_str());
            }
        }
        return php_end(s, start, ")");
    }
    if s.starts_with("@@") {
        return 2;
    }
    if let Some(rest) = s.strip_prefix("@verbatim") {
        return 9 + after(rest, "@endverbatim");
    }
    if s.strip_prefix("@php")
        .is_some_and(|r| r.starts_with(char::is_whitespace))
    {
        // Blade stores raw PHP blocks before PHP tokenization.
        // The first literal terminator closes the region even in quotes.
        return 4 + after(&s[4..], "@endphp");
    }
    1
}

pub(super) fn scan<'a>(text: &'a str, mut visit: impl FnMut(usize, Site<'a>)) {
    let mut pos = 0;
    let mut tag: Option<&str> = None;
    let mut quote = None;
    let mut suppress_tags_until = 0;
    while let Some(next) = text[pos..].find(['<', '>', '@', '{', '\'', '"']) {
        pos += next;
        let s = &text[pos..];
        let token = s.as_bytes()[0];
        if token == b'@' {
            pos += directive(s, crate::next::selected("Blade"), |name| {
                visit(pos, Site::View(name))
            });
        } else if let Some(rest) = s.strip_prefix("{{--") {
            pos += 4 + after(rest, "--}}");
        } else if s.starts_with("{{") {
            pos += 2 + after(&s[2..], "}}");
        } else if s.starts_with("{!!") {
            pos += 3 + after(&s[3..], "!!}");
        } else if s.starts_with("<?php") || s.starts_with("<?=") {
            pos = php_end(text, pos + 2, "?>");
        } else if pos < suppress_tags_until {
            pos += 1;
        } else if let Some(name) = tag {
            if quote == Some(token) {
                quote = None;
            } else if quote.is_none() {
                match token {
                    b'\'' | b'"' => quote = Some(token),
                    b'>' => {
                        if vue::raw_text(&name.to_ascii_lowercase())
                            && text.as_bytes()[pos - 1] != b'/'
                        {
                            suppress_tags_until = vue::raw_text_end(text, name, pos + 1);
                        }
                        tag = None;
                    }
                    _ => (),
                }
            }
            pos += 1;
        } else if s.starts_with("<!--") {
            suppress_tags_until = vue::comment(text, pos);
            pos += 4;
        } else if let Some(open) = re!(r"^<([A-Za-z][\w.-]*)(?:\s|/?>)").captures(s) {
            let Some(name) = open.get(1).map(|token| token.as_str()) else {
                break;
            };
            if let Some(component) = name.strip_prefix("x-") {
                visit(pos, Site::Component(component));
            }
            tag = Some(name);
            pos += 1 + name.len();
        } else {
            pos += 1;
        }
    }
}

#[test]
fn blade_conditional_directives_use_the_view_argument() {
    let target = |directive_text: &str| {
        let mut result = None;
        directive(directive_text, true, |name| result = Some(name.to_owned()));
        result
    };
    for args in [
        r#"@includeIf("shared.widget", ['a' => ')'])"#,
        "@includeIsolated('shared.widget')",
        "@includeWhen($show ?? false, 'shared.widget')",
        "@includeUnless(!$hide, 'shared.widget')",
        "@each('shared.widget', $items, 'item')",
    ] {
        assert_eq!(target(args).as_deref(), Some("shared.widget"));
    }
    for args in [
        "@includeIf($name)",
        "@includeIf('shared.' . $name)",
        "@includeWhen(check($a, 'nested'), $name)",
        "@includeWhen('condition', $name)",
        "@@includeIf('escaped')",
        "@includeFirst(['a', 'b'])",
    ] {
        assert_eq!(target(args), None);
    }
}

// RegisterErrorViewPaths adds the errors directory under every configured
// view root before Laravel's built-in fallback. Other namespaces require
// application registration and cannot be inferred from a directory name.
pub(crate) fn blade_view_key(name: &str) -> String {
    if let Some(error) = name.strip_prefix("errors::") {
        format!("blade/errors/{}", error.replace('.', "/"))
    } else {
        format!("blade/{}", name.replace('.', "/"))
    }
}

#[test]
fn blade_error_views_use_laravel_registered_namespace() {
    let mut keys = Vec::new();
    for text in [
        "@extends('errors::minimal')",
        "@include(\"errors::pages.custom\")",
        "@include('vendor::missing')",
        "@extends('errors::' . $layout)",
    ] {
        directive(text, true, |name| keys.push(blade_view_key(name)));
    }
    assert_eq!(keys, ["blade/errors/minimal", "blade/errors/pages/custom"]);
    directive("@extends('errors::minimal')", false, |_| panic!("legacy"));
}

// Aligned with the routed host check. Only complete literal style blocks
// can account for otherwise overlong lines. Keep minified markup skipped.
pub(crate) fn blade_style_only(src: &[u8]) -> bool {
    let (mut inside, mut found) = (false, false);
    for raw in src.split(|&b| b == b'\n') {
        let line = raw.trim_ascii();
        if raw.len() > 5000 {
            if !inside || line.contains(&b'<') {
                return false;
            }
            found = true;
        }
        match line {
            b"<style>" if !inside => inside = true,
            b"</style>" if inside => inside = false,
            b"<style>" | b"</style>" => return false,
            _ if inside && line.contains(&b'<') => return false,
            _ => (),
        }
    }
    found && !inside
}

#[test]
fn blade_literal_css_does_not_hide_the_document() {
    let css = "h1{color:red}".repeat(500);
    assert!(blade_style_only(
        format!("<style>\n{css}\n</style>\n@yield('body')").as_bytes()
    ));
    for text in [
        format!("<style>\n{css}"),
        format!("<style>\n</style>{css}\n</style>"),
        format!("<style>\n{css}\n</style>\n{css}"),
        format!("<script>\n{css}\n</script>"),
    ] {
        assert!(!blade_style_only(text.as_bytes()));
    }
}
