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
                    "needs" if field.value.is_empty() => {
                        for line in body {
                            if let Some(item) = line.trim().strip_prefix("- ") {
                                needs.insert(unquote(
                                    &item[..separator(item, b'#').unwrap_or(item.len())],
                                ));
                            }
                        }
                    }
                    "needs" => {
                        // A flow sequence may span several lines, with comments.
                        for part in std::iter::once(field.value).chain(body.iter().copied()) {
                            let part = &part[..separator(part, b'#').unwrap_or(part.len())];
                            for name in part.trim().trim_matches(['[', ']']).split(',') {
                                needs.insert(unquote(name));
                            }
                            if !field.value.starts_with('[') || part.trim_end().ends_with(']') {
                                break;
                            }
                        }
                    }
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
    let mut level = None;
    let mut key_indent = None;
    // Inside a step's `with:` block.
    let mut with = false;
    for (i, line) in body.iter().enumerate().filter(|(_, l)| !ignored(l)) {
        let n = indent(line);
        let text = if let Some(rest) = line.trim_start().strip_prefix("- ") {
            if n != *level.get_or_insert(n) {
                continue;
            }
            key_indent = Some(n + 2 + indent(rest));
            steps.push(run_scripts::Step::default());
            with = false;
            rest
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
