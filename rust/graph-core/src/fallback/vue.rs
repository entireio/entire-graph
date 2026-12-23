// Position-preserving views of a Vue single-file component. Template
// expressions and quoted attributes can themselves contain tag-like text.
use super::*;
use std::ops::Range;

#[derive(Default)]
pub(crate) struct View {
    pub script: Vec<u8>,
    markup: Vec<u8>,
    pub sources: Vec<String>,
    language: Option<&'static str>,
    unsupported: bool,
}

fn tag(text: &str, at: usize) -> Option<(&str, &str, usize)> {
    let rest = &text[at + 1..];
    let name = re!(r"^[A-Za-z][A-Za-z0-9-]*").find(rest)?.as_str();
    let rest = &rest[name.len()..];
    if !rest.starts_with(['>', '/', ' ', '\t', '\r', '\n']) {
        return None;
    }
    let mut quote = None;
    for (i, b) in rest.bytes().enumerate() {
        if quote.is_some() {
            if quote == Some(b) {
                quote = None;
            }
        } else if matches!(b, 34 | 39) {
            quote = Some(b)
        } else if b == b'<' {
            return None;
        } else if b == b'>' {
            return Some((name, &rest[..i], text.len() - rest.len() + i + 1));
        }
    }
    None
}
fn comment(text: &str, at: usize) -> usize {
    text[at + 4..]
        .find("-->")
        .map_or(text.len(), |i| at + 7 + i)
}
fn body(text: &str, name: &str, start: usize) -> (Range<usize>, usize) {
    let mut depth = 1;
    let mut pos = start;
    let mut template = name == "template";
    let closing = format!("</{name}");
    while let Some(offset) = text[pos..].find(|c| c == '<' || template && c == '{') {
        pos += offset;
        let rest = &text[pos..];
        if rest.starts_with("{{") {
            if let Some(i) = rest[2..].find("}}") {
                pos += i + 4;
            } else {
                template = false;
                pos += 2;
            }
        } else if name == "template" && rest.starts_with("<!--") {
            pos = comment(text, pos);
        } else if rest.starts_with(&closing)
            && rest[closing.len()..].starts_with(['>', '/', ' ', '\t', '\r', '\n'])
        {
            let Some(end) = rest.find('>') else { break };
            depth -= 1;
            if depth == 0 {
                return (start..pos, pos + end + 1);
            }
            pos += end + 1;
        } else if !matches!(name, "script" | "style") && rest.starts_with('<') {
            if let Some((child, attrs, end)) = tag(text, pos) {
                if child == name && !attrs.trim_end().ends_with('/') {
                    depth += 1;
                }
                pos = end;
            } else {
                pos += 1
            }
        } else {
            pos += 1
        }
    }
    (start..text.len(), text.len())
}

pub(crate) fn view(src: &[u8]) -> View {
    let raw = String::from_utf8_lossy(src);
    let lower = raw.to_ascii_lowercase();
    let blank: Vec<_> = raw
        .bytes()
        .map(|c| if matches!(c, 10 | 13) { c } else { 32 })
        .collect();
    let mut v = View {
        script: blank.clone(),
        markup: blank.clone(),
        ..Default::default()
    };
    let (mut typed, mut jsx) = (false, false);
    let mut pos = 0;
    while let Some(i) = lower[pos..].find('<') {
        pos += i;
        if lower[pos..].starts_with("<!--") {
            pos = comment(&lower, pos);
            continue;
        }
        let Some((name, attrs, end)) = tag(&lower, pos) else {
            pos += 1;
            continue;
        };
        let (range, next) = if attrs.trim_end().ends_with('/') {
            (end..end, end)
        } else {
            body(&lower, name, end)
        };
        pos = next;
        if name == "template" {
            v.markup[range.clone()].copy_from_slice(&raw.as_bytes()[range]);
            continue;
        }
        if name != "script" {
            continue;
        }
        let original = &raw[end - 1 - attrs.len()..end - 1];
        if let Some(c) = re!(r#"(?:^|\s)(?i:src)\s*=\s*["']([^"']+)["']"#).captures(original) {
            v.sources.push(c[1].to_owned());
        }
        v.script[range.clone()].copy_from_slice(&raw.as_bytes()[range.clone()]);
        if raw[range].trim().is_empty() {
            continue;
        }
        if let Some(c) = re!(r#"(?:^|\s)lang\s*=\s*["']?([^"'\s>/]+)"#).captures(attrs) {
            match &c[1] {
                "js" | "javascript" => {}
                "ts" | "typescript" => typed = true,
                "tsx" => {
                    typed = true;
                    jsx = true
                }
                "jsx" => jsx = true,
                _ => v.unsupported = true,
            }
        }
        v.language = Some(match (typed, jsx) {
            (true, true) => "tsx",
            (true, false) => "ts",
            (false, true) => "jsx",
            _ => "js",
        });
    }
    if v.unsupported || v.language.is_none() {
        v.script = blank;
        v.language = None;
    }
    v
}
fn script_type_arguments(src: &str) -> String {
    let code = crate::edges::resolver::masked(src);
    let mut parts = vec![];
    let mut end = 0;
    for m in re!(r"\b(?:define(?:Props|Emits|Model|Slots)|reactive|ref|shallowRef|shallowReactive|computed)\s*<").find_iter(&code) {
        if m.start() < end {
            continue;
        }
        end = code.len();
        let mut depth = 1;
        for (i, b) in code.bytes().enumerate().skip(m.end()) {
            if b == b'<' {
                depth += 1
            }
            if b == b'>' && code.as_bytes()[i - 1] != b'=' {
                depth -= 1;
                if depth == 0 {
                    end = i + 1;
                    if code[end..].trim_start().starts_with('(') {
                        parts.push(&src[m.end()..i])
                    }
                    break;
                }
            }
        }
    }
    parts.join(", ")
}
pub(super) fn component(path: &str, src: &[u8], mut component: Entity) -> Parsed {
    let v = view(src);
    let mut html = parse(path, "HTML", &v.markup);
    if let Some(ext) = v.language {
        let lang = if ext.starts_with('t') {
            "TypeScript"
        } else {
            "JavaScript"
        };
        let mut scripts =
            crate::syntax::parse_source(&format!("{path}.{ext}"), lang, &v.script, true);
        for d in scripts.failures.iter_mut().chain(&mut scripts.warnings) {
            d.file_path = path.into();
        }
        if scripts.entities.is_empty()
            && scripts.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT")
        {
            return scripts;
        }
        let types = script_type_arguments(&String::from_utf8_lossy(&v.script));
        if !types.is_empty() {
            component.signature_types = Some(Box::new((types, String::new())));
        }
        html.entities.push(component);
        html.entities.append(&mut scripts.entities);
        scripts.entities = html.entities;
        scripts
    } else {
        html.entities.insert(0, component);
        if v.unsupported {
            html.failures.push(Diagnostic{code:"E_UNSUPPORTED_LANGUAGE".into(),file_path:path.into(),severity:"warning".into(),effect_scope:"file".into(),effect_on_semantic_completeness:"component inventory retained, but script declarations and relations are unavailable".into(),detail:"Vue script language is not supported".into(),..Default::default()});
        }
        html
    }
}
