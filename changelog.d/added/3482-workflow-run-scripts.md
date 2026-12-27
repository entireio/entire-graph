A GitHub Actions workflow job is now linked to each repository script its
steps run by a literal path: a `CALLS` edge from the job to the script file
for `./scripts/build.sh`, `bash scripts/lint.sh` or `python tools/report.py`
in a step's `run:` text, also on a line of a `run: |` block and under a
literal `working-directory`. A path built from a variable, an expression, a
glob or a command substitution, or a step that changes directory or uses
another shell, gets no edge.
