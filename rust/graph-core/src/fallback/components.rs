//! Svelte and Astro separate executable scripts from markup. Keep every byte
//! offset stable so the JS parser and relation pass share source locations.
use super::{vue, *};
use crate::edges::routes::delimiter;

#[derive(Default)]
pub(crate) struct View {
    script: Vec<u8>,
    tags: Vec<(usize, usize, String)>,
    typed: bool,
    unsupported: bool,
    unterminated: bool,
}

impl View {
    pub fn apply(self, f: &mut File) {
        f.content = self.script;
        f.template_tags = self.tags;
    }
}

// A front matter fence occupies its own line. A later horizontal rule in
// markup must never begin a script.
fn front_matter(text: &str, view: &mut View) -> usize {
    let mut lines = text.split_inclusive('\n');
    let Some(open) = lines.next() else { return 0 };
    if open.trim_start_matches('\u{feff}').trim_end() != "---" {
        return 0;
    }
    let mut offset = open.len();
    for line in lines {
        if line.trim_end() == "---" {
            view.script[open.len()..offset].copy_from_slice(&text.as_bytes()[open.len()..offset]);
            view.typed = true;
            return offset + line.len();
        }
        offset += line.len();
    }
    view.unterminated = true;
    text.len()
}

pub(crate) fn view(file: &File) -> View {
    let text = String::from_utf8_lossy(&file.content);
    let mut v = View {
        script: text
            .bytes()
            .map(|b| if matches!(b, 10 | 13) { b } else { b' ' })
            .collect(),
        ..Default::default()
    };
    let svelte = file.language == "Svelte";
    let mut pos = if svelte {
        0
    } else {
        front_matter(&text, &mut v)
    };
    let (mut line, mut counted) = (1, 0);
    while let Some(i) = text[pos..].find(['<', '{']) {
        pos += i;
        let rest = &text[pos..];
        if rest.starts_with("<!--") {
            pos = vue::comment(&text, pos);
            continue;
        }
        if rest.starts_with('{') {
            let Some(end) = delimiter(&rest[1..], '}') else {
                break;
            };
            pos += end + 2;
            continue;
        }
        let Some(name) = re!(r"^<[A-Za-z_$][\w$.:\-]*").find(rest) else {
            pos += 1;
            continue;
        };
        let attrs = &rest[name.end()..];
        let Some(stop) = delimiter(attrs, '>') else {
            break;
        };
        let end = pos + name.end() + stop + 1;
        let name = &name.as_str()[1..];
        let attrs = &attrs[..stop];
        if vue::raw_text(name) && !attrs.trim_end().ends_with('/') {
            // Inline scripts in Astro are browser code, outside front matter.
            if svelte && name == "script" {
                let Some(close) = re!(r"</script\s*>").find_at(&text, end) else {
                    v.unterminated = true;
                    break;
                };
                for attr in vue::attributes()
                    .captures_iter(attrs)
                    .filter(|c| &c[1] == "lang")
                {
                    match attr.iter().skip(2).flatten().next().map(|m| m.as_str()) {
                        Some("ts" | "typescript") => v.typed = true,
                        Some("js" | "javascript") => (),
                        _ => v.unsupported = true,
                    }
                }
                v.script[end..close.start()].copy_from_slice(&text.as_bytes()[end..close.start()]);
                pos = close.end();
            } else {
                pos = vue::raw_text_end(&text, name, end);
            }
            continue;
        }
        if name.as_bytes()[0].is_ascii_uppercase() || name.contains('.') {
            line += text.as_bytes()[counted..pos]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            counted = pos;
            v.tags.push((pos, line, name.into()));
        }
        pos = end;
    }
    if v.unsupported || v.unterminated {
        v.script.clear();
        v.tags.clear();
    }
    v
}

pub(crate) fn parse(file: &File) -> (Parsed, View) {
    let v = view(file);
    // Keep the original inventory symbols, including Astro's document ID.
    let mut result = super::parse(&file.path, &file.language, &file.content);
    if file.language == "Astro" {
        let document = &result.entities[0];
        result.entities.push(simple(
            "component",
            &document.name,
            &format!("Astro component {}", document.name),
            1,
            document.end_line,
            &document.name,
        ));
    }
    if v.unsupported || v.unterminated {
        let (code, reason) = if v.unsupported {
            ("E_UNSUPPORTED_LANGUAGE", "script language is not supported")
        } else {
            ("E_PARSE_ERROR", "script block is unterminated")
        };
        result.failures.push(Diagnostic {
            code: code.into(),
            file_path: file.path.clone(),
            severity: "warning".into(),
            effect_scope: "file".into(),
            effect_on_semantic_completeness: "component inventory retained, but script declarations and relations are unavailable".into(),
            detail: format!("{} {reason}", file.language),
            ..Default::default()
        });
    } else if !v.script.trim_ascii().is_empty() {
        let (lang, ext) = if v.typed {
            ("TypeScript", "ts")
        } else {
            ("JavaScript", "js")
        };
        let mut scripts = crate::syntax::parse(&format!("{}.{ext}", file.path), lang, &v.script);
        for d in scripts.failures.iter_mut().chain(&mut scripts.warnings) {
            d.file_path.clone_from(&file.path);
        }
        result.entities.append(&mut scripts.entities);
        result.failures = scripts.failures;
        result.warnings = scripts.warnings;
    }
    (result, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, language: &str, text: &str) -> File {
        File {
            path: path.into(),
            language: language.into(),
            id: path.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn markup_and_styles_never_become_scripts_or_render_sites() {
        let input = file(
            "Page.svelte",
            "Svelte",
            concat!(
                "<!-- <script>function fake() {}</script> <Ghost/> -->\r\n",
                "<script context='module'>export function setup() {}</script>\r\n",
                "<style>body {content:'<Ghost/>'}</style>\r\n",
                "<script lang='ts'>\r\nfunction start(v: string) { setup() }\r\n</script>\r\n",
                "<div data-note='<Ghost/>'>{'<Ghost/>'}</div>\r\n",
                "<Card show={count > 0}/>"
            ),
        );
        let (result, v) = parse(&input);
        assert!(result.failures.is_empty(), "{:?}", result.failures);
        assert_eq!(v.script.len(), input.content.len());
        assert_eq!(v.tags.len(), 1);
        assert_eq!(v.tags[0].1, 8);
        assert_eq!(v.tags[0].2, "Card");
        assert_eq!(
            result
                .entities
                .iter()
                .map(|e| (e.name.as_str(), e.start_line))
                .collect::<Vec<_>>(),
            [("Page", 1), ("setup", 2), ("start", 5)]
        );
        let astro = file(
            "Page.astro",
            "Astro",
            "<script>function fake() {}</script>\n---\nfunction fake2() {}\n---",
        );
        assert!(view(&astro).script.trim_ascii().is_empty());
    }

    #[test]
    fn broken_blocks_keep_component_inventory_and_report_the_original_path() {
        for (input, code) in [
            (
                file("A.svelte", "Svelte", "<script lang='coffee'>x = 1</script>"),
                "E_UNSUPPORTED_LANGUAGE",
            ),
            (
                file("A.astro", "Astro", "---\nconst x = 1"),
                "E_PARSE_ERROR",
            ),
            (
                file("A.svelte", "Svelte", "<script>function bad() {"),
                "E_PARSE_ERROR",
            ),
            (
                file("A.astro", "Astro", "---\nfunction broken( {\n---\n"),
                "E_PARSE_ERROR",
            ),
        ] {
            let parsed = crate::parse(&input);
            assert!(parsed.entities.iter().any(|e| e.kind == "component"));
            assert!(
                parsed
                    .failures
                    .iter()
                    .any(|d| d.file_path == input.path && d.code == code),
                "{:?}",
                parsed.failures
            );
        }
    }

    #[test]
    fn render_only_template_needs_no_script_calls() {
        let mut inv = Inventory {
            files: vec![
                file(
                    "Page.astro",
                    "Astro",
                    "---\nimport Item from './Item.svelte'\n---\n<Item />",
                ),
                file("Item.svelte", "Svelte", "<span/>"),
            ],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut calls = vec![];
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push(r)
            }
        });
        assert_eq!(calls.len(), 1);
        assert!(calls[0].to_id.ends_with(":component:Item"));
    }

    #[test]
    fn template_imports_use_jsx_binding_and_evidence_rules() {
        for (lang, ext, open, close) in [
            ("Astro", "astro", "---", "---"),
            ("Svelte", "svelte", "<script lang='ts'>", "</script>"),
        ] {
            let page = format!("Page.{ext}");
            let src = format!("{open}\nimport Alias from './Child.svelte'\nimport type Fake from './Fake.svelte'\nimport {{ run as invoke }} from './helpers'\nfunction save() {{\n invoke()\n}}\ninvoke()\n{close}\n<Alias/><Fake/><Alias/>\n<style>body {{content:'<Alias/>'}}</style>");
            let mut inv = Inventory {
                full: true,
                files: vec![
                    file(&page, lang, &src),
                    file("Child.svelte", "Svelte", "<span/>"),
                    file("Fake.svelte", "Svelte", "<span/>"),
                    file("helpers.ts", "TypeScript", "export function run() {}"),
                    file("other.ts", "TypeScript", "export function run() {}"),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut edges = vec![];
            crate::edges::resolve(&inv, &mut |r| edges.push(r));
            let calls = edges
                .iter()
                .filter(|r| r.kind == "CALLS")
                .collect::<Vec<_>>();
            assert_eq!(calls.len(), 3, "{edges:?}");
            for (owner, line) in [(":component:Page", 8), (":function:save", 6)] {
                let call = calls
                    .iter()
                    .find(|r| {
                        r.from_id.ends_with(owner) && r.to_id.ends_with("helpers.ts:function:run")
                    })
                    .unwrap();
                assert_eq!(call.resolution, "import_resolved");
                assert_eq!(call.evidence[0].start_line, line);
                assert_eq!(call.evidence[0].end_line, line);
            }
            let tag = calls
                .iter()
                .find(|r| r.to_id.ends_with(":component:Child"))
                .unwrap();
            assert!(tag.from_id.ends_with(":component:Page"));
            assert_eq!(tag.resolution, "import_resolved");
            assert_eq!(tag.evidence.len(), 2);
            assert!(tag.evidence.iter().all(|e| e.kind == "render_site"
                && e.start_line == 10
                && e.file_path == page
                && e.detail == "Alias"));
        }
    }
}
