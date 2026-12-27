A GitHub Actions workflow job is now linked to each repository script its
steps run by a literal path: a `CALLS` edge from the job to the script file
for `./scripts/build.sh`, `bash scripts/lint.sh` or `python tools/report.py`
in a step's `run:` text, also on a line of a `run: |` block and under a
literal `working-directory`. A path built from a variable, an expression, a
glob or a command substitution, a step that anywhere in its text changes
directory, sources a file, assigns `PATH`, `PWD` or `CDPATH` or defines a
function, a step that uses a shell other than bash or sh, a step with no shell set on a runner other than
a literal `ubuntu-` or `macos-` label, and every step of a job whose checkout
sets `path:` or `repository:` get no edge.
