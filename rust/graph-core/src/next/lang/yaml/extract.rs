use super::{Backend, Extract};

pub(super) const YAML: Backend = Backend::new(
    Extract::File(|f| crate::yaml::parse(&f.path, &f.language, &f.content)),
    false,
);

pub(crate) fn validate_yaml(path: &str, src: &[u8], masked: &[u8]) -> crate::model::Parsed {
    use crate::syntax::{parse_masked, tree_sitter_yaml, Language, ParseMode, Stages};
    parse_masked(
        path,
        src,
        (masked.into(), None),
        (
            Language::Yaml,
            unsafe { tree_sitter_yaml() },
            &Stages {
                finish: Some(flow_sections),
                ..Stages::DIAGNOSTICS
            },
        ),
        0,
        ParseMode::Source,
        None,
    )
}

// A flow mapping can occupy just one line. Read keys from the validated
// tree, never from split commas or colons inside scalar values.
fn flow_sections(view: &crate::syntax::View<'_>, parsed: &mut crate::model::Parsed) {
    if !crate::next::use_family("YAML")
        || view.root.has_error()
        || view.src.len() != view.masked.len()
    {
        return;
    }
    for document in view.root.children() {
        let Some(mapping) = document
            .child(b"flow_node")
            .and_then(|n| n.child(b"flow_mapping"))
        else {
            continue;
        };
        for pair in mapping
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"flow_pair")
        {
            let Some(key) = pair.field(b"key") else {
                continue;
            };
            let [scalar] = *key.children().as_slice() else {
                continue;
            };
            if !matches!(
                scalar.ty(),
                b"plain_scalar" | b"single_quote_scalar" | b"double_quote_scalar"
            ) {
                continue;
            }
            let Ok(raw) = std::str::from_utf8(scalar.text(view.src)) else {
                continue;
            };
            if let Some(mut entity) = crate::yaml::flow_section(view.path, raw, pair.text(view.src))
            {
                entity.start_line = pair.start_line();
                entity.end_line = pair.end_line();
                entity.source_start_byte = pair.start();
                entity.source_end_byte = pair.end();
                parsed.entities.push(entity);
            }
        }
    }
}

#[test]
fn yaml_flow_sections_use_top_level_scalar_keys_only() {
    let src = br#"{Stock: [a, b], Order: {id: 11}, "key: 2": 3}"#;
    let parsed = crate::yaml::parse("probe.yaml", "YAML", src);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let mut keys: Vec<_> = parsed.entities.iter().map(|e| e.name.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["Order", "Stock", "key: 2"]);
}

#[test]
fn yaml_workflow_keys_are_also_ordinary_mapping_keys_outside_workflows() {
    let block = b"name: release\njobs:\n  build:\n    runs-on: linux\n";
    let flow = br#"{name: release, "jobs": [build]}"#;
    for src in [block.as_slice(), flow.as_slice()] {
        for (path, is_workflow) in [("app.yml", false), (".github/workflows/release.yml", true)] {
            let parsed = crate::yaml::parse(path, "YAML", src);
            assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
            for key in ["name", "jobs"] {
                assert_eq!(
                    parsed
                        .entities
                        .iter()
                        .filter(|e| e.kind == "section" && e.name == key)
                        .count(),
                    usize::from(!is_workflow),
                    "{path}: {key}"
                );
            }
            if src == block {
                assert!(parsed
                    .entities
                    .iter()
                    .any(|e| e.kind == "job" && e.name == "jobs.build"));
                assert_eq!(
                    parsed.entities.iter().any(|e| e.kind == "workflow"),
                    is_workflow
                );
            }
        }
    }
}

#[test]
fn yaml_multi_doc_mapping_keys_and_sequence_jobs_retain_sections() {
    let source = b"name: one\n---\nname: two\njobs:\n- template: compile.yml\n  parameters:\n    name: compiler\n";
    let parsed = crate::yaml::parse("pipeline.yml", "YAML", source);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let mut keys = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "section")
        .map(|e| (e.name.as_str(), e.start_line))
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(keys, [("jobs", 4), ("name", 1), ("name", 3)]);
}
