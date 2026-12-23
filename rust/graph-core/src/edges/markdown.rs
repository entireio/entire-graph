//! Full-profile Markdown references are mentions, never calls. Read the same
//! event stream for fresh and cached symbols so an overlay can change either
//! end of a link, or introduce a second definition of a once-unique name.
use super::*;
use crate::fallback::markdown::{events, line_starts, visible};
use percent_encoding::percent_decode_str;
use pulldown_cmark::{Event, Tag};

type Anchors<'a> = HashMap<String, &'a Symbol>;

fn anchors(file: &File) -> Anchors<'_> {
    let mut targets = Anchors::new();
    let mut counters = HashMap::<String, usize>::new();
    for s in file.symbols.iter().filter(|s| s.kind == "section") {
        // A path without a fragment denotes the first section. Anchor text
        // follows the rendered heading, independent of compound ID suffixes.
        targets.entry(String::new()).or_insert(s);
        let title = s
            .signature
            .strip_prefix("markdown heading ")
            .unwrap_or(&s.qualified_name);
        let base = re!(r"[^\p{L}\p{M}\p{N}_ -]")
            .replace_all(title, "")
            .to_lowercase()
            .replace(' ', "-");
        let mut key = base.clone();
        let n = counters.entry(base.clone()).or_default();
        while targets.contains_key(&key) {
            *n += 1;
            key = format!("{base}-{n}");
        }
        targets.insert(key, s);
    }
    targets
}

fn link<'a>(docs: &HashMap<&str, Anchors<'a>>, source: &str, url: &str) -> Option<&'a Symbol> {
    let (path, fragment) = url.split_once('#').unwrap_or((url, ""));
    let path = path.split('?').next()?;
    let path = percent_decode_str(path).decode_utf8().ok()?;
    if path.starts_with("//") || path.split('/').next()?.contains(':') {
        return None;
    }
    let dest = if path.is_empty() {
        source.to_owned()
    } else {
        let mut parts = Vec::new();
        if !path.starts_with('/') {
            parts.extend(source.split('/'));
            parts.pop();
        }
        for component in path.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    parts.pop()?;
                }
                _ => parts.push(component),
            }
        }
        parts.join("/")
    };
    let anchor = percent_decode_str(fragment)
        .decode_utf8()
        .ok()?
        .to_lowercase();
    docs.get(dest.as_str())?.get(&anchor).copied()
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let documents = || {
        inv.files
            .iter()
            .filter(|f| !f.skip && f.language == "Markdown" && !f.symbols.is_empty())
    };
    let docs: HashMap<_, _> = documents().map(|f| (f.path.as_str(), anchors(f))).collect();
    if docs.is_empty() {
        return;
    }
    // Index just the names mentioned in code spans. A second distinct match
    // permanently disqualifies a name, even across languages or directories.
    let mut names = HashMap::<String, Option<&Symbol>>::new();
    let mut sites = Vec::new();
    for f in documents() {
        let text = String::from_utf8_lossy(&f.content);
        let lines = line_starts(&text);
        let mut sections = f.symbols.iter().filter(|s| s.kind == "section").peekable();
        let mut owner = None;
        for (event, range) in events(&visible(&text)) {
            let (detail, target) = match event {
                Event::Start(Tag::Link { dest_url, .. }) => {
                    let Some(to) = link(&docs, &f.path, &dest_url) else {
                        continue;
                    };
                    (dest_url, Some(to))
                }
                Event::Code(name) => (name, None),
                _ => continue,
            };
            let start = lines.partition_point(|&offset| offset <= range.start);
            while sections.peek().is_some_and(|s| s.start_line <= start) {
                owner = sections.next();
            }
            let Some(from) = owner else { continue };
            if target.is_none() {
                names.entry(detail.to_string()).or_default();
            }
            let end = lines.partition_point(|&offset| offset < range.end);
            // A reference-style link can reuse a long destination many
            // times. Retain the actual citation as evidence, once per site.
            let detail = if target.is_some() {
                text[range].to_owned()
            } else {
                detail.into_string()
            };
            sites.push((from, target, start, end, detail));
        }
    }
    if !names.is_empty() {
        for s in inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language != "Markdown")
            .flat_map(|f| &f.symbols)
        {
            if matches!(s.kind.as_str(), "document" | "section") {
                continue;
            }
            for key in [&s.name, &s.qualified_name] {
                if let Some(slot) = names.get_mut(key) {
                    if slot.is_some_and(|prev| prev.id != s.id) {
                        names.remove(key);
                    } else {
                        *slot = Some(s);
                    }
                }
            }
        }
    }
    let mut edges = Vec::new();
    let mut by_target = HashMap::new();
    let mut section = "";
    for (from, target, start, end, detail) in sites {
        let (to, kind, reason) = match target {
            Some(s) => (s, "markdown_link", "Markdown link to a section"),
            None => {
                let Some(&Some(s)) = names.get(&detail) else {
                    continue;
                };
                (
                    s,
                    "markdown_code",
                    "Markdown code span names a unique symbol",
                )
            }
        };
        if from.id != section {
            edges.drain(..).for_each(&mut *emit);
            by_target.clear();
            section = &from.id;
        }
        let i = *by_target.entry(&to.id).or_insert_with(|| {
            edges.push(Relation {
                record_type: "relation",
                from_id: from.id.clone(),
                to_id: to.id.clone(),
                kind: "X-ENTIRE:REFERENCES".into(),
                confidence: 1.0,
                reason: reason.into(),
                relation_scope: if from.file_path == to.file_path {
                    "file"
                } else {
                    "workspace"
                }
                .into(),
                resolution: "exact".into(),
                target_kind: "symbol".into(),
                provenance: "EXTRACTED".into(),
                ..Default::default()
            });
            edges.len() - 1
        });
        append_evidence(
            &mut edges[i],
            Evidence::new(kind, &from.file_path, start, end, &detail),
        );
    }
    edges.into_iter().for_each(emit);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, language: &str, text: &str) -> File {
        File {
            path: path.into(),
            language: language.into(),
            id: format!("file:{path}"),
            content: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn links_target_the_first_section_or_an_exact_anchor_in_the_resolved_file() {
        let mut inv = Inventory {
            full: true,
            files: vec![
                file(
                    "guide/start.md",
                    "Markdown",
                    r#"# Overview
[Root](../ref/My%20API.mdx)
## 例.More
[Usage](../ref/./My%20API.mdx#caf%C3%A9-usage)
[Second][duplicate]
[Back](#overview)
[Missing](../ref/My%20API.mdx#unknown)
[Outside](../../ref/My%20API.mdx)
[External](https://example.test/ref/My%20API.mdx)
![Image](../ref/My%20API.mdx)
`[code](../ref/My%20API.mdx)`
<!-- [hidden](../ref/My%20API.mdx) -->

[duplicate]: ../ref/My%20API.mdx#café-usage-1
"#,
                ),
                file(
                    "ref/My API.mdx",
                    "Markdown",
                    "# API\n## Café Usage\n## Café Usage\n",
                ),
            ],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        resolve(&inv, &mut |r| edges.push(r));
        let src = &inv.files[0].symbols;
        let dst = &inv.files[1].symbols;
        assert_eq!(src[1].name, "例.More");
        assert_eq!(src[1].container_id, src[0].id);
        assert_eq!(edges.len(), 4, "{edges:#?}");
        for (r, (from, to, line)) in edges.iter().zip([
            (&src[0], &dst[0], 2),
            (&src[1], &dst[1], 4),
            (&src[1], &dst[2], 5),
            (&src[1], &src[0], 6),
        ]) {
            assert_eq!(r.from_id, from.id);
            assert_eq!(r.to_id, to.id);
            assert_eq!(r.kind, "X-ENTIRE:REFERENCES");
            assert_eq!(r.evidence.len(), 1);
            assert_eq!(r.evidence[0].start_line, line);
        }
    }

    #[test]
    fn anchor_spacing_distinguishes_normalized_heading_names() {
        let mut inv = Inventory {
            full: true,
            files: vec![
                file("doc.md", "Markdown", "# Guide\nAn inline <!-- is literal here.\n## More\n[one](ref.md#foo-bar) [two](ref.md#foo--bar)"),
                file("ref.md", "Markdown", "# Foo  **Bar**\n# Foo Bar"),
            ],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        resolve(&inv, &mut |r| edges.push(r));
        let sections = &inv.files[1].symbols;
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].from_id, inv.files[0].symbols[1].id);
        assert_eq!(edges[0].to_id, sections[1].id);
        assert_eq!(edges[1].to_id, sections[0].id);
        assert_eq!(sections[1].id, format!("{}#2", sections[0].id));
    }

    #[test]
    fn code_spans_require_one_exact_match_across_the_repository() {
        let mut inv = Inventory {
            full: true,
            files: vec![
                file("a.md", "Markdown", r#"`Unique`
# Topic
## Examples
`Unique` and ``Unique``, `unique`, `Shared`, `Missing`, `Unique()`, `Worker.Run`.
## Hidden
<!-- `Unique` -->
prose <!--
## Example
`Unique`
-->
~~~
# Hidden
`Unique`
~~~
"#),
                file("a.go", "Go", "package a\nfunc Unique() {}\nfunc Shared() {}\ntype Worker struct{}\nfunc (Worker) Run() {}\n"),
                file("b.py", "Python", "def Shared(): pass\n"),
            ],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "X-ENTIRE:REFERENCES" {
                edges.push(r)
            }
        });
        assert_eq!(edges.len(), 2, "{edges:#?}");
        assert!(edges
            .iter()
            .all(|r| r.from_id.ends_with(":section:Examples")));
        assert!(edges[0].to_id.ends_with(":function:Unique"));
        assert_eq!(edges[0].evidence.len(), 2);
        assert!(edges[1].to_id.ends_with(":method:Worker.Run"));
        inv.full = false;
        super::super::resolve(&inv, &mut |r| assert_ne!(r.kind, "X-ENTIRE:REFERENCES"));
    }
}
