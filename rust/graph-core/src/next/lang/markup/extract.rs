use super::{Backend, Extract};
use crate::{
    fallback,
    model::{File, Parsed},
};
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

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
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"<\s*([A-Za-z_][A-Za-z0-9_.:-]*)\b").expect("XML tag expression")
    });
    let text = String::from_utf8_lossy(&file.content);
    let mut result = Parsed::default();
    fallback::manifest_entities(&file.path, &file.language, &file.content, &mut result);
    let mut tags = HashSet::new();
    for (index, line) in text.split('\n').enumerate() {
        if let Some(tag) = TAG.captures(line).and_then(|m| m.get(1)) {
            let name = tag.as_str();
            if tags.insert(name) {
                result.entities.push(fallback::simple(
                    "element",
                    name,
                    &format!("xml element {name}"),
                    index + 1,
                    index + 1,
                    line.trim(),
                ));
            }
        }
    }
    match fallback::xml::statements(&text) {
        Ok(statements) => result.entities.extend(statements),
        Err(detail) => result.failures.insert(
            0,
            crate::syntax::diagnostic(&file.path, "E_PARSE_ERROR", detail.into()),
        ),
    }
    result
}
