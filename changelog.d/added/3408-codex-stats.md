`entire graph stats` now reads native Codex rollouts, from `--transcript`,
`--sessions-dir` or the checkout's sessions under `$CODEX_HOME/sessions/`, and
reports their Graph use, exploration, delivered result bytes, follow-up and
token usage. Each recognizable command in a batch counts once, asynchronous
results are matched by call and execution IDs, and output a batch cannot split
between its commands is reported as unattributed instead of priced.
