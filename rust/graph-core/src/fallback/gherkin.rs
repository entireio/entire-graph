//! Parse the source supplied by the host, including its language directive.
//! A scenario outline is one declaration, regardless of its example rows.
use crate::model::*;
use crate::syntax::{diagnostic, fingerprint};
use ::gherkin::{Feature, Span};

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut result = Parsed::default();
    let text = String::from_utf8_lossy(src);
    let Ok(feature) = Feature::parse(&text, Default::default()) else {
        result.failures.push(diagnostic(
            path,
            "E_PARSE_ERROR",
            "could not parse Gherkin feature".into(),
        ));
        return result;
    };
    let mut add = |kind: &str, title: &str, keyword: &str, line: usize, span: Span| {
        // The parser adds a final newline when the file lacks one.
        let block = text[span.start..span.end.min(text.len())].trim_end();
        let mut entity = Entity {
            kind: kind.into(),
            name: if title.is_empty() { keyword } else { title }.into(),
            signature: normalize(&format!("{keyword}: {title}")),
            start_line: line,
            name_line: line,
            end_line: line + block.lines().count().saturating_sub(1),
            source_start_byte: span.start,
            source_end_byte: span.start + block.len(),
            body_hash: hash(&normalize(block)),
            ..Default::default()
        };
        entity.fingerprint = fingerprint(&entity, block);
        result.entities.push(entity);
    };
    add(
        "feature",
        &feature.name,
        &feature.keyword,
        feature.position.line,
        feature.span,
    );
    for scenario in feature
        .scenarios
        .iter()
        .chain(feature.rules.iter().flat_map(|r| &r.scenarios))
    {
        add(
            "scenario",
            &scenario.name,
            &scenario.keyword,
            scenario.position.line,
            scenario.span,
        );
    }
    result
}
