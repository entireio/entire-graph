//! A workflow step whose `run:` text runs a script of the repository by a
//! literal path links its job to that script. The text is read as Bash, so
//! only a command the shell grammar shows as run counts. A step whose
//! directory or shell is computed or not a POSIX shell gives no link.
use super::*;
use crate::syntax::run_scripts::scripts;
use std::collections::{BTreeSet, HashMap};

/// The run text of a step and the direct keys that decide where it runs.
#[derive(Default)]
pub(super) struct Step {
    pub run: Option<Run>,
    pub dir: Option<String>,
    pub shell: Option<String>,
    // A checkout step, and whether its `with:` sets `path:` or
    // `repository:`, putting the code elsewhere or checking out another one.
    pub checkout: bool,
    pub moves: bool,
}

pub(super) struct Run {
    text: String,
    // The line of the file the text starts on, from 1.
    line: usize,
}

/// `defaults: run:` of a job or of the workflow.
#[derive(Clone, Default)]
pub(super) struct Defaults {
    dir: Option<String>,
    shell: Option<String>,
}

impl Defaults {
    /// These defaults, each key unset here taken from `outer`.
    pub(super) fn or(self, outer: &Defaults) -> Defaults {
        Defaults {
            dir: self.dir.or_else(|| outer.dir.clone()),
            shell: self.shell.or_else(|| outer.shell.clone()),
        }
    }
}

/// The `defaults: run:` keys among `fields`, the keys of a job or of the
/// workflow.
pub(super) fn defaults(lines: &[&str], fields: &[Block]) -> Defaults {
    let mut out = Defaults::default();
    for defaults in fields.iter().filter(|f| f.key == "defaults") {
        for run in children(lines, defaults).iter().filter(|f| f.key == "run") {
            for key in children(lines, run) {
                match key.key {
                    "working-directory" => out.dir = Some(key.value.to_owned()),
                    "shell" => out.shell = Some(key.value.to_owned()),
                    _ => (),
                }
            }
        }
    }
    out
}

/// The text of the `run:` key on `body[i]`, a key indented `key`, whose
/// value `pair` read as `value`. `offset` is the index of `body[0]` among
/// the file's lines. Only a literal block (`|`, `|-`, `|+`) or a scalar on
/// one line without escapes is read: folding or escapes would make the
/// shell text differ from the lines.
pub(super) fn text(body: &[&str], i: usize, key: usize, value: &str, offset: usize) -> Option<Run> {
    let rest = &body[i + 1..];
    let inside = |l: &&str| l.trim().is_empty() || indent(l) > key;
    let raw = if matches!(value, "|" | "|-" | "|+") {
        let block: Vec<&str> = rest.iter().copied().take_while(inside).collect();
        if block
            .iter()
            .any(|l| l.trim_start_matches(' ').starts_with('\t'))
        {
            return None;
        }
        let first = block.iter().find(|l| !l.trim().is_empty())?;
        let n = indent(first);
        let mut text = String::new();
        for l in block {
            if !l.trim().is_empty() {
                text.push_str(l.get(n..).filter(|_| indent(l) >= n)?);
            }
            text.push('\n');
        }
        return expressions(&text).map(|text| Run {
            text,
            line: offset + i + 2,
        });
    } else {
        value
    };
    // A plain scalar may go on over more lines, folded into one.
    let continued = rest
        .iter()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| indent(l) > key);
    if raw.is_empty()
        || continued
        || raw.starts_with(['>', '|', '*', '&', '!', '\'', '"'])
        || raw.contains('\\')
        || raw.contains("''")
    {
        return None;
    }
    expressions(raw).map(|text| Run {
        text: text + "\n",
        line: offset + i + 1,
    })
}

// The text with each `${{ }}` expression replaced by a shell expansion of
// the same length, so a path holding one is computed. None when one is
// never closed.
fn expressions(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${{") {
        let end = start + rest[start..].find("}}")? + 2;
        out.push_str(&rest[..start]);
        out.push('$');
        // Keep line breaks so the lines after it keep their numbers.
        out.extend(
            rest[start + 1..end]
                .chars()
                .map(|c| if c == '\n' { '\n' } else { '_' }),
        );
        rest = &rest[end..];
    }
    out.push_str(rest);
    Some(out)
}

/// The files of the inventory by path.
pub(super) struct Files<'a>(HashMap<&'a str, &'a File>);

impl<'a> Files<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        Files(inv.files.iter().map(|f| (f.path.as_str(), f)).collect())
    }

    /// Link `job` of the workflow at `path` to each script its steps run.
    pub(super) fn resolve(
        &self,
        path: &str,
        job: &Symbol,
        steps: &[Step],
        defaults: &Defaults,
        runs_on: Option<&str>,
        emit: &mut dyn FnMut(Relation),
    ) {
        // A checkout elsewhere means a relative path names other files.
        if steps.iter().any(|s| s.checkout && s.moves) {
            return;
        }
        // With no shell set, the runner picks it: only a literal hosted
        // label of a POSIX runner (`ubuntu-…`, `macos-…`) is known to run a
        // POSIX shell; a self-hosted or custom label, a matrix or an
        // expression is not.
        let posix_runner = runs_on.is_some_and(|r| {
            let r = r.trim().trim_matches(['"', '\'']);
            !r.contains(['$', '{', '[', ' ', ','])
                && (r.starts_with("ubuntu-") || r.starts_with("macos-"))
        });
        let mut seen = BTreeSet::new();
        for step in steps {
            let Some(run) = &step.run else {
                continue;
            };
            let shell = step.shell.as_deref().or(defaults.shell.as_deref());
            let posix = match shell {
                None => posix_runner,
                Some(s) => {
                    let program = s.split_whitespace().next().unwrap_or_default();
                    matches!(program, "bash" | "sh")
                }
            };
            let dir = step
                .dir
                .as_deref()
                .or(defaults.dir.as_deref())
                .unwrap_or("");
            if !posix || dir.starts_with('/') || dir.contains(['$', '\\', '*', '?', '~']) {
                continue;
            }
            for script in scripts(&run.text) {
                if script.path.starts_with('/') {
                    continue;
                }
                let target_path = crate::edges::clean_path(dir, &script.path);
                let Some(target) = self.0.get(target_path.as_str()) else {
                    continue;
                };
                let language = match (script.shell, script.language) {
                    (true, _) => Some("Bash"),
                    (false, language) => language,
                };
                if language.is_some_and(|l| target.language != l)
                    || target.path == path
                    || !seen.insert(target.id.clone())
                {
                    continue;
                }
                let line = run.line + script.line - 1;
                emit(Relation {
                    record_type: "relation",
                    from_id: job.id.clone(),
                    to_id: target.id.clone(),
                    kind: "CALLS".into(),
                    confidence: 0.9,
                    reason: "Workflow step runs a repository script".into(),
                    relation_scope: "workspace".into(),
                    resolution: "exact".into(),
                    target_kind: "file".into(),
                    provenance: "EXTRACTED".into(),
                    evidence: vec![Evidence::new(
                        "github_actions_run",
                        path,
                        line,
                        line,
                        &script.path,
                    )],
                    ..Default::default()
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, language: &str, text: &str) -> File {
        let mut file = File {
            id: format!("test:file:{path}"),
            path: path.into(),
            language: language.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        };
        if language == "YAML" {
            file.symbols = crate::symbols::records("test", &file, entities(path, text));
        }
        file
    }

    #[test]
    fn run_steps_link_jobs_to_literal_repository_scripts() {
        let workflow = r#"defaults:
  run:
    shell: bash
jobs:
  build:
    steps:
      - run: ./scripts/build.sh
      - name: tools
        run: |
          set -e
          # ./scripts/comment.sh
          bash scripts/lint.sh "${{ inputs.mode }}"
          python tools/report.py
          echo ./scripts/echoed.sh
      - run: ./build.sh
        working-directory: app
      - run: bash "$DIR/build.sh"
      - run: ./scripts/*.sh
      - run: ${{ inputs.script }}
      - run: python tools/lint.sh
      - run: ./scripts/missing.sh
      - run: ./scripts/build.sh
        working-directory: ${{ inputs.dir }}
  windows:
    defaults:
      run:
        shell: pwsh
    steps:
      - run: ./scripts/build.sh
  folded:
    steps:
      - run: >
          ./scripts/build.sh
      - run: |
          cd app
          ./build.sh
"#;
        let mut files = vec![file(".github/workflows/ci.yml", "YAML", workflow)];
        for (path, language) in [
            ("scripts/build.sh", "Bash"),
            ("scripts/lint.sh", "Bash"),
            ("scripts/comment.sh", "Bash"),
            ("scripts/echoed.sh", "Bash"),
            ("scripts/a.sh", "Bash"),
            ("tools/report.py", "Python"),
            ("tools/lint.sh", "Bash"),
            ("app/build.sh", "Bash"),
        ] {
            files.push(file(path, language, "true\n"));
        }
        let inv = Inventory {
            files,
            ..Default::default()
        };
        let mut edges = vec![];
        crate::yaml::resolve(&inv, &mut |e| {
            if e.kind == "CALLS" {
                let line = e.evidence[0].start_line;
                edges.push((
                    e.from_id.rsplit(':').next().unwrap().to_owned(),
                    e.to_id,
                    line,
                ));
            }
        });
        let want = [
            ("jobs.build", "test:file:scripts/build.sh", 7),
            ("jobs.build", "test:file:scripts/lint.sh", 12),
            ("jobs.build", "test:file:tools/report.py", 13),
            ("jobs.build", "test:file:app/build.sh", 15),
        ];
        let want: Vec<_> = want
            .iter()
            .map(|&(from, to, line)| (from.to_owned(), to.to_owned(), line))
            .collect();
        assert_eq!(edges, want);
    }
}
