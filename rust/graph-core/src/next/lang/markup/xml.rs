//! A mapper declares statements by id. Keep the generic XML element inventory
//! alongside them, including the original per-tag configuration records.
use super::{LazyLock, Regex};
use crate::model::{hash, normalize, Entity};
use quick_xml::{
    events::{BytesStart, Event},
    name::ResolveResult,
    NsReader, XmlVersion,
};

const INVALID: &str = "invalid mapper XML; statement bindings omitted";

fn identifier(name: &str) -> bool {
    // Compare the decoded spelling exactly. Combining marks can continue
    // a Java identifier, but cannot start one.
    re!(r"\A[\p{L}\p{Nl}\p{Sc}\p{Pc}][\p{L}\p{Nl}\p{Sc}\p{Pc}\p{Nd}\p{Mn}\p{Mc}]*\z").is_match(name)
}

// Validate references in every attribute, even when the tag supplies no name.
// Only predefined entities are resolved. Never load a DTD.
fn attribute(tag: &BytesStart<'_>, key: Option<&str>) -> Result<Option<String>, &'static str> {
    let mut value = None;
    for attr in tag.attributes() {
        let attr = attr.map_err(|_| INVALID)?;
        // The reader accepts '<' between quotes. Only its escaped form is
        // valid XML, even on tags that do not declare a statement.
        if attr.value.contains('<') {
            return Err(INVALID);
        }
        let decoded = attr
            .normalized_value_with(
                XmlVersion::Implicit1_0,
                128,
                quick_xml::escape::resolve_predefined_entity,
            )
            .map_err(|_| INVALID)?;
        // A numeric reference can decode to a Unicode scalar that XML 1.0
        // forbids. Check the characters without unescaping a second time.
        if !decoded.chars().all(|c| {
            matches!(
                c,
                '\t' | '\n' | '\r' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..
            )
        }) {
            return Err(INVALID);
        }
        if Some(attr.key.as_ref()) == key {
            value = Some(decoded.into_owned());
        }
    }
    Ok(value)
}

// The production inventory records the first matching name per line,
// independently of mapper syntax. Reuse the document line sink for it.
pub(crate) fn line_elements(text: &str, out: &mut Vec<Entity>) {
    super::lines(text, out, |line, sink| {
        if let Some(c) = re!(r"<\s*([A-Za-z_][A-Za-z0-9_.:-]*)\b").captures(line) {
            sink.add("element", &c[1], format!("xml element {}", &c[1]), true);
        }
    });
}

// Only the document element and its immediate children can declare names.
// A later parse error invalidates the whole batch, including closed statements.
pub(crate) fn statements(
    text: &str,
    mut element: impl FnMut(&str, usize, &str),
) -> Result<Vec<Entity>, &'static str> {
    // A single large attribute can be repeated in every qualified name.
    // Keep the total copied namespace bytes linear in the input size.
    let mut budget = text.len().saturating_mul(16);
    // Reader positions exclude a leading UTF-8 BOM. Entity ranges and
    // source slices both use byte offsets in the original file.
    let offset = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut xml = NsReader::from_str(text);
    xml.config_mut().check_comments = true;
    let mut namespace = None;
    let mut root_seen = false;
    let mut depth = 0usize;
    let mut line = 1;
    let mut pending: Option<Entity> = None;
    let mut select_key: Option<Entity> = None;
    let mut out = Vec::new();
    loop {
        let start = offset + xml.buffer_position() as usize;
        let event = match xml.read_event() {
            Ok(event) => event,
            // No evidence that an unrelated XML document is a mapper.
            Err(_) if namespace.is_none() => return Ok(Vec::new()),
            Err(_) => return Err(INVALID),
        };
        let end = offset + xml.buffer_position() as usize;
        let start_line = line;
        line += text.as_bytes()[start..end]
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        let open = matches!(event, Event::Start(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let tag_name = tag.name();
                element(tag_name.as_ref(), start_line, &text[start..end]);
                let plain = depth <= 2
                    && matches!(
                        xml.resolver().resolve_element(tag_name).0,
                        ResolveResult::Unbound
                    );
                if depth == 0 {
                    if root_seen && namespace.is_some() {
                        return Err(INVALID);
                    }
                    if !root_seen && plain && tag_name.as_ref() == "mapper" {
                        namespace = attribute(&tag, Some("namespace"))?
                            .filter(|n| n.split('.').all(identifier));
                    }
                    root_seen = true;
                } else if let (
                    1,
                    true,
                    kind @ ("select" | "insert" | "update" | "delete"),
                    Some(owner),
                ) = (depth, plain, tag_name.as_ref(), namespace.as_deref())
                {
                    if let Some(id) = attribute(&tag, Some("id"))?.filter(|id| identifier(id)) {
                        budget = budget.checked_sub(owner.len()).ok_or(
                            "mapper namespace expansion exceeds the file budget; statement bindings omitted"
                        )?;
                        let name = format!("{owner}.{id}");
                        pending = Some(Entity {
                            kind: "statement".into(),
                            signature: format!("xml {kind} {name}"),
                            name,
                            start_line,
                            source_start_byte: start,
                            ..Default::default()
                        });
                    }
                } else if namespace.is_some() {
                    // Syntax errors in nested tags also invalidate the document.
                    attribute(&tag, None)?;
                    // MyBatis registers a direct selectKey child as a
                    // separate mapped statement using the parent's id.
                    if depth == 2
                        && plain
                        && tag_name.as_ref() == "selectKey"
                        && crate::next::use_family("XML")
                    {
                        if let Some(parent) = &pending {
                            budget = budget.checked_sub(parent.name.len()).ok_or(
                                "mapper namespace expansion exceeds the file budget; statement bindings omitted"
                            )?;
                            let name = format!("{}!selectKey", parent.name);
                            select_key = Some(Entity {
                                kind: "statement".into(),
                                signature: format!("xml selectKey {name}"),
                                name,
                                start_line,
                                source_start_byte: start,
                                ..Default::default()
                            });
                        }
                    }
                }
                depth += usize::from(open);
            }
            Event::End(_) => depth = depth.checked_sub(1).ok_or(INVALID)?,
            Event::Eof if depth == 0 || namespace.is_none() => return Ok(out),
            Event::Eof => return Err(INVALID),
            Event::Text(t) if depth == 0 && !t.trim_ascii().is_empty() => {
                return namespace.map_or(Ok(out), |_| Err(INVALID));
            }
            Event::CData(_) | Event::GeneralRef(_) if depth == 0 => {
                return namespace.map_or(Ok(out), |_| Err(INVALID));
            }
            Event::Decl(_) | Event::DocType(_) if namespace.is_some() => return Err(INVALID),
            _ => continue,
        }
        let closed = match depth {
            1 => pending.take(),
            2 => select_key.take(),
            _ => None,
        };
        if let Some(mut statement) = closed {
            statement.end_line = line;
            statement.source_end_byte = end;
            let block = text.get(statement.source_start_byte..end).ok_or(INVALID)?;
            statement.body_hash = hash(&normalize(block));
            statement.fingerprint = crate::syntax::fingerprint(&statement, block);
            out.push(statement);
        }
    }
}

#[test]
fn mybatis_select_key_uses_its_own_span_and_parent_statement_id() {
    let xml = r#"<mapper namespace="store.Writer">
    <insert id="save">
        <selectKey keyProperty="id" resultType="int" order="BEFORE">
            select next_id()
        </selectKey>
        <if test="flag"><selectKey/></if>
        <selectKey xmlns="other"/>
    </insert>
    <selectKey/>
</mapper>"#;
    let result = statements(xml, |_, _, _| {}).expect("valid XML");
    assert_eq!(result.len(), 2);
    let key = result
        .iter()
        .find(|s| s.name == "store.Writer.save!selectKey")
        .expect("key statement");
    assert_eq!((key.start_line, key.end_line), (3, 5));
    let parent = result
        .iter()
        .find(|s| s.name == "store.Writer.save")
        .expect("parent statement");
    assert_eq!((parent.start_line, parent.end_line), (2, 8));
}
