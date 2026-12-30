use super::{Backend, Extract};
use crate::{
    fallback,
    model::{File, Parsed},
};
use std::collections::HashSet;

pub(super) const XML: Backend = Backend::new(Extract::File(xml), false);
pub(super) const MARKDOWN: Backend = Backend::new(
    Extract::Text(|_, bytes| {
        let mut parsed = Parsed::default();
        fallback::markdown::extract(&String::from_utf8_lossy(bytes), &mut parsed.entities);
        parsed
    }),
    false,
);

// Keep the first occurrence of each tag alongside mapper statements.
// Manifest diagnostics follow syntax diagnostics, in input order.
fn xml(file: &File) -> Parsed {
    let text = String::from_utf8_lossy(&file.content);
    let mut result = Parsed::default();
    fallback::manifest_entities(&file.path, &file.language, &file.content, &mut result);
    let mut tags = HashSet::new();
    let mut lines = text.lines().enumerate().peekable();
    let statements = fallback::xml::statements(&text, |name, start, token| {
        if tags.contains(name) {
            return;
        }
        tags.insert(name.to_owned());
        // Keep the legacy hash for the first tag on each line. Hashing
        // the whole line per tag would be quadratic for minified XML.
        while lines.peek().is_some_and(|(n, _)| n + 1 < start) {
            lines.next();
        }
        let block = lines
            .next_if(|(n, _)| n + 1 == start)
            .map_or(token, |(_, line)| line.trim());
        let mut item = fallback::simple(
            "element",
            name,
            &format!("xml element {name}"),
            start,
            start,
            block,
        );
        // XML names can contain non-ASCII characters that slug() discards.
        item.name = name.to_owned();
        result.entities.push(item);
    });
    match statements {
        Ok(statements) => result.entities.extend(statements),
        Err(detail) => result.failures.insert(
            0,
            crate::syntax::diagnostic(&file.path, "E_PARSE_ERROR", detail.into()),
        ),
    }
    result
}

#[test]
fn element_inventory_tracks_opening_events_only() {
    let text = r#"<?xml version="1.0"?>
<!-- <fake/> -->
<catalog>
  <book/><price/><book/>
  <![CDATA[<not_markup/>]]>
  <étiquette/>
</catalog>"#;
    let result = xml(&File {
        language: "XML".into(),
        path: "catalog.xml".into(),
        content: text.as_bytes().to_vec(),
        ..File::default()
    });
    assert!(result.failures.is_empty());
    let names = result
        .entities
        .iter()
        .filter(|e| e.kind == "element")
        .map(|e| (e.name.as_str(), e.start_line))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [("catalog", 3), ("book", 4), ("price", 4), ("étiquette", 6)]
    );
}
