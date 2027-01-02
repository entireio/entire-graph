use super::*;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

pub(crate) fn events(text: &str) -> impl Iterator<Item = (Event<'_>, std::ops::Range<usize>)> {
    Parser::new_ext(text, Options::ENABLE_YAML_STYLE_METADATA_BLOCKS).into_offset_iter()
}

// A multiline comment starting after prose can be split by a heading
// before the inline parser sees the closer. Mask these spans ahead of block
// parsing. Preserve newlines and offsets, and leave literal examples alone.
pub(crate) fn visible(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("<!--") {
        return text.into();
    }
    let mut literals = events(text)
        .filter_map(|(event, range)| match event {
            Event::Code(_) | Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => Some(range),
            _ => None,
        })
        .peekable();
    let mut result = String::new();
    let mut end = 0;
    let mut scanned = 0;
    for (start, _) in text.match_indices("<!--") {
        if start < scanned {
            continue;
        }
        while literals.peek().is_some_and(|r| r.end <= start) {
            literals.next();
        }
        if literals.peek().is_some_and(|r| r.contains(&start))
            || text[..start]
                .bytes()
                .rev()
                .take_while(|&b| b == b'\\')
                .count()
                % 2
                != 0
        {
            continue;
        }
        // Advance even over single-line comments, which need no mask.
        // No later opener can have a closer if this one has none. Leave
        // an unmatched marker to CommonMark's inline/block rules.
        let Some(offset) = text[start + 4..].find("-->") else {
            break;
        };
        scanned = start + 4 + offset + 3;
        if text[start..scanned].contains('\n') {
            result.push_str(&text[end..start]);
            result.extend(
                text[start..scanned]
                    .bytes()
                    .map(|b| if b == b'\n' { '\n' } else { ' ' }),
            );
            end = scanned;
        }
    }
    if end == 0 {
        return text.into();
    }
    result.push_str(&text[end..]);
    result.into()
}

pub(crate) fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

pub(crate) fn extract(text: &str, out: &mut Vec<Entity>) {
    let lines = line_starts(text);
    // Close each section at the next heading of equal or higher rank. The
    // stack has at most six entries, including the heading currently read.
    let mut open: Vec<(HeadingLevel, usize)> = Vec::new();
    let finish = |e: &mut Entity, end: usize| {
        let block = &text[lines[e.start_line - 1]..lines.get(end).copied().unwrap_or(text.len())];
        e.end_line = end;
        e.body_hash = hash(&normalize(block));
        // A terminal newline is not a second line in a heading-only section.
        e.fingerprint = crate::syntax::fingerprint(e, block.trim_end_matches(['\r', '\n']));
    };
    let mut title = String::new();
    let mut heading = None;
    let mut count = 0;
    for (event, range) in events(&visible(text)) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                let start = lines.partition_point(|&offset| offset <= range.start);
                while open.last().is_some_and(|&(rank, _)| rank >= level) {
                    let Some((_, index)) = open.pop() else {
                        break;
                    };
                    finish(&mut out[index], start - 1);
                }
                heading = Some((level, start));
                title.clear();
            }
            Event::Text(s) | Event::Code(s) if heading.is_some() => title.push_str(&s),
            Event::SoftBreak | Event::HardBreak if heading.is_some() => title.push(' '),
            Event::End(TagEnd::Heading(_)) => {
                let Some((level, start)) = heading.take() else {
                    continue;
                };
                // Keep the existing slug convention, extending it to Unicode
                // without changing the ASCII-only names of other fallbacks.
                let slug = re!(r"[^\p{L}\p{M}\p{N}_.:/-]+").replace_all(&title, "-");
                let name = slug.trim_matches('-');
                open.push((level, out.len()));
                out.push(Entity {
                    kind: "section".into(),
                    name: if name.is_empty() { "section" } else { name }.into(),
                    // Preserve rendered spacing for fragment resolution, including
                    // on a cached symbol with no parser state.
                    signature: format!("markdown heading {title}"),
                    start_line: start,
                    ..Default::default()
                });
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                let start = lines.partition_point(|&offset| offset <= range.start);
                let lang = re!(r"^[A-Za-z0-9_+-]+")
                    .find(&info)
                    .map_or("text", |m| m.as_str());
                count += 1;
                out.push(simple(
                    "code_fence",
                    &format!("code_fence_{count}_{lang}"),
                    &format!("markdown code fence {lang}"),
                    start,
                    start,
                    text[range].lines().next().unwrap_or_default().trim(),
                ));
            }
            _ => {}
        }
    }
    let end = lines.len() - usize::from(text.ends_with('\n'));
    for (_, index) in open {
        finish(&mut out[index], end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_sections_include_their_bodies_and_exclude_non_headings() {
        let text = "---\r\n# yaml\r\n---\r\n# Résumé 日本語\r\n<!--\r\n## comment\r\n-->\r\n\
                    ## Child\r\n````md\r\n```\r\n# fenced\r\n````\r\n### Detail\r\ntext\r\n\
                    ## Peer\r\nend\r\n# Next\r\nlast\r\n";
        let mut entities = Vec::new();
        extract(text, &mut entities);
        assert_eq!(
            entities
                .iter()
                .map(|e| (e.name.as_str(), e.start_line, e.end_line))
                .collect::<Vec<_>>(),
            [
                ("Résumé-日本語", 4, 16),
                ("Child", 8, 14),
                ("code_fence_1_md", 9, 9),
                ("Detail", 13, 14),
                ("Peer", 15, 16),
                ("Next", 17, 18)
            ]
        );
        assert_eq!(entities[3].body_hash, hash("### Detail text"));
    }

    #[test]
    fn inline_comment_cannot_reopen_a_section_and_literal_comments_do_not_hide_headings() {
        let mut entities = Vec::new();
        extract(
            "# First\nprose <!--\n# Hidden\n-->\n`<!--`\n## Next\n~~~\n<!--\n~~~\n# End",
            &mut entities,
        );
        assert_eq!(
            entities.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["First", "Next", "code_fence_1_text", "End"]
        );
    }

    #[test]
    fn comment_scan_leaves_unclosed_inline_text_and_skips_repeated_openers() {
        let mut entities = Vec::new();
        extract(
            "# Start\nUse <!-- to begin a comment.\n# Next\ntext",
            &mut entities,
        );
        assert_eq!(entities[0].end_line, 2);
        assert_eq!(entities[1].name, "Next");

        let mut line = "<!--".repeat(100_000);
        assert_eq!(visible(&line), line);
        line.push_str(" -->");
        assert_eq!(visible(&line), line);
        line.push_str(" text <!--\n# Hidden\n-->\n# End");
        let masked = visible(&line);
        assert!(masked.starts_with(&line[..400_000]));
        assert!(masked.ends_with("# End"));
        assert!(!masked.contains("Hidden"));
    }

    #[test]
    fn setext_and_indented_headings_count_real_eof_lines() {
        let mut entities = Vec::new();
        extract("Title\n=====\nbody\n  ## Child\nlast", &mut entities);
        assert_eq!(entities.len(), 2);
        assert_eq!((entities[0].start_line, entities[0].end_line), (1, 5));
        assert_eq!((entities[1].start_line, entities[1].end_line), (4, 5));
    }
}
