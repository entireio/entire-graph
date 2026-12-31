//! Parse the source supplied by the host, including its language directive.
//! A scenario outline is one declaration, regardless of its example rows.
use crate::model::*;
use crate::syntax::{diagnostic, fingerprint};
use ::gherkin::{Feature, Span};

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut result = Parsed::default();
    let text = String::from_utf8_lossy(src);
    let Some(feature) = Feature::parse(&text, Default::default()).ok().or_else(|| {
        let projected = table_projection(&text)?;
        Feature::parse(projected, Default::default()).ok()
    }) else {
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
    // Use the same lexical ownership as the Cucumber AST. A background
    // belongs to its feature or rule, not to each expanded example.
    let scopes = crate::next::use_family("Gherkin");
    for rule in std::iter::once(None).chain(feature.rules.iter().map(Some)) {
        let (background, scenarios) = if let Some(rule) = rule {
            if scopes {
                add(
                    "rule",
                    &rule.name,
                    &rule.keyword,
                    rule.position.line,
                    rule.span,
                );
            }
            (&rule.background, &rule.scenarios)
        } else {
            (&feature.background, &feature.scenarios)
        };
        if let Some(bg) = background.as_ref().filter(|_| scopes) {
            add(
                "background",
                &bg.name,
                &bg.keyword,
                bg.position.line,
                bg.span,
            );
        }
        for scenario in scenarios {
            add(
                "scenario",
                &scenario.name,
                &scenario.keyword,
                scenario.position.line,
                scenario.span,
            );
        }
    }
    result
}

// Cucumber closes cells only at unescaped pipes. Its lexer keeps unknown
// escapes literal, and ignores text after the final delimiter. The bundled
// grammar rejects both. Retry with byte-aligned rows so spans and hashes
// continue to refer to the original source. Leave doc strings untouched.
fn table_projection(text: &str) -> Option<String> {
    let mut buf = text.as_bytes().to_vec();
    let mut offset = 0;
    let mut fence = None;
    let mut width = None;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let line = raw.trim_end_matches(['\r', '\n']);
        let content = line.trim_start_matches([' ', '\t']);
        if let Some(mark) = fence {
            if content.trim_end() == mark {
                fence = None;
            }
            continue;
        }
        if !content.starts_with('|') {
            fence = ["\"\"\"", "```"]
                .into_iter()
                .find(|mark| content.starts_with(mark));
            width = None;
            continue;
        }
        let row = &mut buf[start + line.len() - content.len()..start + line.len()];
        let mut last = 0;
        let mut cells = 0;
        let mut i = 1;
        while i < row.len() {
            match row[i] {
                b'|' => {
                    last = i;
                    cells += 1;
                }
                b'\\' => match row.get(i + 1) {
                    Some(b'n' | b'|' | b'\\') => i += 1,
                    _ => row[i] = b'_',
                },
                _ => {}
            }
            i += 1;
        }
        if cells == 0 || width.replace(cells).is_some_and(|n| n != cells) {
            return None;
        }
        row[last + 1..].fill(b' ');
    }
    (buf != text.as_bytes())
        .then(|| String::from_utf8(buf).ok())
        .flatten()
}

#[test]
fn cucumber_table_boundaries_preserve_original_source_ranges() {
    let text = "Feature: Sales\r\n  Scenario: Names\r\n    Given a table\r\n      | café | a\\|b | tail\r\n      | \\o | 漢字 | \\\r\n  Scenario: Next\r\n    Then done\r\n";
    let parsed = parse("sample.feature", text.as_bytes());
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    assert_eq!(parsed.entities.len(), 3);
    let names = &parsed.entities[1];
    assert_eq!(names.name, "Names");
    assert!(text[names.source_start_byte..names.source_end_byte].contains("漢字 |"));
    assert_eq!(parsed.entities[2].start_line, 6);
    for row in ["| bad", "| a | b | \\o"] {
        let broken = format!("Feature: Sales\nScenario: S\n Given list\n | good |\n {row}\n");
        assert!(!parse("broken.feature", broken.as_bytes())
            .failures
            .is_empty());
    }
}

#[test]
fn cucumber_rule_and_feature_backgrounds_have_separate_scopes() {
    let src = b"Feature: Checkout
  Background: Store
    Given a store
  Rule: Deals
    Background:
      Given a sale
    Example: Discount
      Then apply";
    let parsed = parse("shop.feature", src);
    assert!(parsed.failures.is_empty());
    let decls = parsed
        .entities
        .iter()
        .map(|e| (e.kind.as_str(), e.name.as_str(), e.start_line, e.end_line))
        .collect::<Vec<_>>();
    assert_eq!(
        decls,
        [
            ("feature", "Checkout", 1, 8),
            ("background", "Store", 2, 3),
            ("rule", "Deals", 4, 8),
            ("background", "Background", 5, 6),
            ("scenario", "Discount", 7, 8)
        ]
    );
}

#[test]
fn cucumber_rule_owns_the_scenario_outline_but_not_a_prior_scenario() {
    // langmatrix/gherkin, parsed by Cucumber's Gherkin parser and compiler.
    let src = br#"Feature: Ledger balances
  Scenario: Post an entry
    Given an empty ledger
    When I post 10
    Then the balance is 10

  Rule: Display amounts with two decimal places
    Scenario Outline: Show a total
      Given a balance of <amount>
      Then the display reads "<total>"

      Examples:
        | amount | total |
        | 10     | 10.00 |
"#;
    let parsed = parse("ledger.feature", src);
    assert!(parsed.failures.is_empty());
    let rows = parsed
        .entities
        .iter()
        .map(|e| (e.kind.as_str(), e.name.as_str(), e.start_line, e.end_line))
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            ("feature", "Ledger balances", 1, 14),
            ("scenario", "Post an entry", 2, 5),
            ("rule", "Display amounts with two decimal places", 7, 14),
            ("scenario", "Show a total", 8, 14),
        ]
    );
}
