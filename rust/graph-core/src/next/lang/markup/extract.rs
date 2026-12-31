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
    let events = crate::next::use_family("XML");
    if !events {
        fallback::xml::line_elements(&text, &mut result.entities);
    }
    let mut tags = HashSet::new();
    let mut lines = text.lines().enumerate().peekable();
    let statements = fallback::xml::statements(&text, |name, start, token| {
        // A UTF-16 byte stream read as UTF-8 can put entire declarations
        // and end tags in the name. NUL is never an XML name character.
        if !events || name.contains('\0') || tags.contains(name) {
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

#[test]
fn utf16_bytes_do_not_create_nul_delimited_element_names() {
    let bytes = r#"<?xml version="1.0" encoding="UTF-16"?><root></root>"#
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let parsed = xml(&File {
        language: "XML".into(),
        path: "src.xml".into(),
        content: bytes,
        ..File::default()
    });
    assert!(parsed.entities.iter().all(|e| e.kind != "element"));
}

#[test]
fn xml_event_inventory_keeps_qualified_names_and_valid_prefixes() {
    for (source, expected) in [
        (
            r#"<root xmlns:p="urn:outer"><p:leaf/><inner xmlns:p="urn:inner"><p:leaf/></inner></root>"#,
            vec!["root", "p:leaf", "inner"],
        ),
        ("<root><leaf/><run></root>", vec!["root", "leaf", "run"]),
        ("{{ $site := . }}\n<root>\n<leaf/>\n</root>", vec![]),
        (
            "<project><scala.binary.version>1</scala.binary.version></project>",
            vec!["project", "scala.binary.version"],
        ),
    ] {
        let parsed = xml(&File {
            language: "XML".into(),
            path: "src.xml".into(),
            content: source.as_bytes().to_vec(),
            ..File::default()
        });
        assert_eq!(
            parsed
                .entities
                .iter()
                .filter(|e| e.kind == "element")
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            expected,
            "{source}"
        );
    }
}

#[test]
fn mybatis_direct_select_key_has_the_parent_statement_id() {
    let parsed = xml(&File {
        language: "XML".into(),
        path: "entries.xml".into(),
        content: br#"<mapper namespace="catalog.Entries">
<insert id="save"><selectKey resultType="int" keyProperty="id" order="BEFORE">select 1</selectKey>insert into items values (1)</insert>
</mapper>"#.to_vec(),
        ..File::default()
    });
    assert!(parsed.failures.is_empty());
    let mut statements = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "statement")
        .map(|e| e.name.as_str())
        .collect::<Vec<_>>();
    statements.sort_unstable();
    assert_eq!(
        statements,
        ["catalog.Entries.save", "catalog.Entries.save!selectKey"]
    );
}

#[test]
fn xml_events_govern_markdown_name_uniqueness() {
    let mut inv = crate::model::Inventory {
        full: true,
        files: [
            ("doc.md", "Markdown", "# Heading\n\n`h1` and `second`\n"),
            (
                "src.xml",
                "XML",
                "<root>\n<![CDATA[<h1/>]]>\n<first/><second/>\n</root>",
            ),
            (
                "src.ts",
                "TypeScript",
                "export function h1() {}\nexport function second() {}",
            ),
        ]
        .into_iter()
        .map(|(path, language, source)| crate::model::File {
            path: path.into(),
            language: language.into(),
            id: format!("file:{path}"),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    // Exercise the opt-in extractor even when the test binary has the
    // default route. The linker consumes only names and symbol identities.
    let file = &mut inv.files[1];
    file.symbols = xml(file)
        .entities
        .into_iter()
        .map(|e| crate::model::Symbol {
            id: format!(":XML:src.xml:element:{}", e.name),
            language: "XML".into(),
            kind: e.kind.into(),
            qualified_name: e.name.clone(),
            name: e.name,
            file_path: file.path.clone().into(),
            ..Default::default()
        })
        .collect();
    let mut references = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "X-ENTIRE:REFERENCES" {
                references.push(edge.to_id);
            }
        },
        None,
    );
    assert_eq!(references.len(), 1, "{references:?}");
    assert!(references[0].ends_with(":h1"), "{references:?}");
}
