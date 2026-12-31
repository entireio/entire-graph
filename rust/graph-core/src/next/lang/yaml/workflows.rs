//! Actions job dependencies stay within a workflow. Reusable workflows can
//! also refer to another workflow file in the selected inventory.
use super::*;
use std::collections::BTreeMap;

pub(super) fn resolve(inv: &Inventory, files: &[&File], emit: &mut dyn FnMut(Relation)) {
    let workflows = files.iter().filter(|file| workflow(&file.path));
    let mut local: BTreeMap<_, _> = workflows
        .clone()
        .filter_map(|file| {
            Some((
                file.path.as_str(),
                file.symbols.iter().find(|s| s.kind == "workflow")?,
            ))
        })
        .collect();
    for file in files {
        let (dir, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
        if !matches!(name, "action.yml" | "action.yaml") {
            continue;
        };
        if let Some(runs) = file
            .symbols
            .iter()
            .find(|s| s.kind == "section" && s.name == "runs")
        {
            local.insert(dir, runs);
        }
    }
    let scripts = run_scripts::Files::new(inv);
    for file in workflows {
        let src = String::from_utf8_lossy(&file.content);
        let lines: Vec<_> = src.split('\n').collect();
        let top = blocks(&lines, 0, lines.len(), 0);
        let workflow_defaults = run_scripts::defaults(&lines, &top);
        let jobs: BTreeMap<_, _> = file
            .symbols
            .iter()
            .filter(|s| s.kind == "job")
            .map(|s| (s.name.as_str(), s))
            .collect();
        for &job in jobs.values() {
            let mut needs = BTreeSet::new();
            let mut uses = BTreeSet::new();
            let mut steps = vec![];
            let mut runs_on = None;
            let block = Block {
                key: "",
                value: "",
                start: job.start_line - 1,
                end: job.end_line,
            };
            let fields = children(&lines, &block);
            for field in &fields {
                let body = &lines[field.start + 1..field.end];
                match field.key {
                    "needs" => collect_needs(
                        &lines[field.start..field.end],
                        &mut needs,
                        crate::next::use_family("YAML"),
                    ),
                    "uses" => {
                        uses.insert(field.value);
                    }
                    "runs-on" => runs_on = Some(field.value),
                    "steps" => step_actions(body, field.start + 1, &mut uses, &mut steps),
                    _ => (),
                }
            }
            let defaults = run_scripts::defaults(&lines, &fields).or(&workflow_defaults);
            scripts.resolve(&file.path, job, &steps, &defaults, runs_on, emit);
            for name in needs {
                if let Some(target) = jobs.get(name).filter(|t| t.id != job.id) {
                    emit(resources::local(
                        job,
                        target,
                        "file",
                        1.0,
                        "Workflow job requires another job",
                        Evidence::symbol("github_actions_needs", job, name),
                    ));
                }
            }
            for action in uses {
                if let Some(path) = action.strip_prefix("./") {
                    let Some(target) = local.get(path.trim_end_matches('/')) else {
                        continue;
                    };
                    emit(resources::local(
                        job,
                        target,
                        "workspace",
                        1.0,
                        "Workflow job uses a local action or reusable workflow",
                        Evidence::symbol("github_actions_uses", job, action),
                    ));
                } else if !action.is_empty() && !action.contains("${{") {
                    emit(external(
                        job,
                        &format!("github-actions/uses/{action}"),
                        0.9,
                        "Workflow job uses an action or reusable workflow",
                        "github_actions_uses",
                        true,
                    ));
                }
            }
        }
    }
}

// A flow list can start on the key line or below it. Decide the form
// after blank lines and comments, before unquoting scalar job IDs.
fn collect_needs<'a>(field: &[&'a str], needs: &mut BTreeSet<&'a str>, multiline: bool) {
    let Some((&line, body)) = field.split_first() else {
        return;
    };
    let Some(colon) = separator(line, b':') else {
        return;
    };
    // In the production reader an empty key line starts a block sequence.
    // Only the selected workflow reader also accepts a delayed flow value.
    if !multiline && pair(line).is_some_and(|(_, value)| value.is_empty()) {
        for line in body {
            if let Some(item) = line.trim().strip_prefix("- ") {
                needs.insert(unquote(
                    &item[..separator(item, b'#').unwrap_or(item.len())],
                ));
            }
        }
        return;
    }
    let mut parts = std::iter::once(&line[colon + 1..])
        .chain(body.iter().copied())
        .map(|line| line[..separator(line, b'#').unwrap_or(line.len())].trim())
        .filter(|part| !part.is_empty());
    let Some(first) = parts.next() else {
        return;
    };
    if let Some(list) = first.strip_prefix('[') {
        for line in std::iter::once(list).chain(parts) {
            let mut rest = line.strip_suffix(']').unwrap_or(line);
            while !rest.is_empty() {
                let (name, tail) = match separator(rest, b',') {
                    Some(i) => (&rest[..i], &rest[i + 1..]),
                    None => (rest, ""),
                };
                needs.insert(unquote(name));
                rest = tail;
            }
            if line.ends_with(']') {
                break;
            }
        }
    } else if first.starts_with("- ") {
        for line in std::iter::once(first).chain(parts) {
            if let Some(item) = line.strip_prefix("- ") {
                needs.insert(unquote(item));
            }
        }
    } else if parts.next().is_none() {
        needs.insert(unquote(first));
    }
}

// Only read the direct keys of a step, never input values under with: or
// script text under run: (both may contain YAML-looking examples). The
// run: text is kept whole for the scripts it runs. `offset` is the index of
// the first body line among the file's lines.
fn step_actions<'a>(
    body: &[&'a str],
    offset: usize,
    uses: &mut BTreeSet<&'a str>,
    steps: &mut Vec<run_scripts::Step>,
) {
    let separate_mapping = crate::next::use_family("YAML");
    let mut level = None;
    let mut key_indent = None;
    // Inside a step's `with:` block.
    let mut with = false;
    for (i, line) in body.iter().enumerate().filter(|(_, l)| !ignored(l)) {
        let n = indent(line);
        let trimmed = line.trim_start();
        let item = trimmed
            .strip_prefix("- ")
            .or_else(|| (separate_mapping && trimmed.trim_end() == "-").then_some(""));
        let text = if let Some(rest) = item {
            if n != *level.get_or_insert(n) {
                continue;
            }
            steps.push(run_scripts::Step::default());
            with = false;
            // A dash can stand alone with the step mapping indented on
            // the next content line. Its indentation need not be two.
            if separate_mapping && (rest.trim().is_empty() || rest.trim_start().starts_with('#')) {
                key_indent = None;
                continue;
            }
            key_indent = Some(n + 2 + indent(rest));
            rest
        } else if key_indent.is_none() && level.is_some_and(|start| n > start) {
            key_indent = Some(n);
            line
        } else if key_indent == Some(n) {
            line
        } else {
            // A `with:` input that moves or replaces the repository's files.
            if with
                && key_indent.is_some_and(|k| n > k)
                && matches!(pair(line.trim_start()), Some(("path" | "repository", _)))
            {
                if let Some(step) = steps.last_mut() {
                    step.moves = true;
                }
            }
            continue;
        };
        let key = key_indent.unwrap_or(n);
        let Some(step) = steps.last_mut() else {
            continue;
        };
        // Only the lines under a `with:` key are its inputs.
        with = false;
        match pair(text) {
            Some(("uses", action)) => {
                step.checkout = action.starts_with("actions/checkout");
                uses.insert(action);
            }
            Some(("with", value)) => {
                with = true;
                if value.contains("path:") || value.contains("repository:") {
                    step.moves = true;
                }
            }
            Some(("run", value)) => step.run = run_scripts::text(body, i, key, value, offset),
            Some(("working-directory", value)) => step.dir = Some(value.to_owned()),
            Some(("shell", value)) => step.shell = Some(value.to_owned()),
            _ => (),
        }
    }
}

#[test]
fn yaml_workflow_needs_follow_the_first_value_line() {
    for (source, expected) in [
        ("needs: [core, other]", vec!["core", "other"]),
        ("needs:\n  [core, other]", vec!["core", "other"]),
        (
            "needs: # dependencies\n\n  # before list\n  ['core', # test\n   other,]\n",
            vec!["core", "other"],
        ),
        (
            "needs:\n  - core\n  - 'other' # test",
            vec!["core", "other"],
        ),
        ("needs:\n  'core'", vec!["core"]),
        ("needs: core # other", vec!["core"]),
        ("needs: # [core, other]", vec![]),
        ("needs: '[core, other]'", vec!["[core, other]"]),
        ("needs: ['core,other']", vec!["core,other"]),
    ] {
        let mut ids = BTreeSet::new();
        collect_needs(&source.lines().collect::<Vec<_>>(), &mut ids, true);
        assert_eq!(ids.into_iter().collect::<Vec<_>>(), expected, "{source}");
    }
}

#[test]
fn unselected_yaml_needs_only_accepts_block_items_below_the_key() {
    let mut ids = BTreeSet::new();
    collect_needs(&["needs:", "  [core,", "   other]"], &mut ids, false);
    assert!(ids.is_empty());
    collect_needs(
        &["needs:", "  - core", "  - other # comment"],
        &mut ids,
        false,
    );
    assert_eq!(ids.into_iter().collect::<Vec<_>>(), ["core", "other"]);
}

#[test]
fn workflow_step_mapping_can_begin_after_a_standalone_dash() {
    let body = [
        "    -",
        "        name: Checkout",
        "        uses: actions/checkout@v2",
        "        with:",
        "            uses: not-an-action",
        "    - # next step",
        "      # comment",
        "      uses: example/setup@v1",
        "    - run: |",
        "        uses: not-a-step",
    ];
    let mut uses = BTreeSet::new();
    let mut steps = vec![];
    step_actions(&body, 0, &mut uses, &mut steps);
    assert_eq!(steps.len(), 3);
    assert_eq!(
        uses.into_iter().collect::<Vec<_>>(),
        ["actions/checkout@v2", "example/setup@v1"]
    );
}

#[test]
fn yaml_multiline_needs_edges_name_each_prerequisite() {
    let path = ".github/workflows/release.yml";
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: path.into(),
            id: format!("file:{path}"),
            language: "YAML".into(),
            content: b"on: push
jobs:
  core:
    runs-on: ubuntu-latest
    steps:
      - run: echo core
  other:
    runs-on: ubuntu-latest
    steps:
      - run: echo other
  report:
    needs:
      [core,
       other]
    runs-on: ubuntu-latest
    steps:
      - run: echo report
"
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut dependencies = Vec::new();
    resolve(&inv, &[&inv.files[0]], &mut |edge| {
        if edge.kind == "RESOURCE_DEPENDS_ON" && edge.from_id.ends_with(":jobs.report") {
            dependencies.push((edge.to_id, edge.confidence));
        }
    });
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(dependencies.len(), 2, "{dependencies:?}");
    for name in [":jobs.core", ":jobs.other"] {
        assert!(
            dependencies
                .iter()
                .any(|(id, score)| id.ends_with(name) && *score == 1.0),
            "{dependencies:?}"
        );
    }
}
