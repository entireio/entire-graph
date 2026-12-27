A value flag written without `=` no longer takes a following `--flag` as its
value: `cache prune --older-than 1d --repo --dry-run` read `--dry-run` as the
repository and deleted, and `index --report --force` wrote a file named
`--force`. Such a command, or one that ends on a value flag, now fails with
`<command> <flag> requires a value; use <flag>=<value>` and exit 1 before
doing anything. Free-text flags such as `--query` still take any next token
(`doctor --assert` is not free text), and
`-flag` spellings of `cache prune`, `store`, `context`, `setup`,
`agent-guide` and `setup install` follow the same rule, where a following
`-x` naming one of the command's own flags (`cache prune --repo -dry-run`)
is refused as well. An empty value for a
path or duration flag (`--repo=`, `--cache-dir=`, `--older-than=`,
`--output=`, `--report=`) is now an error instead of meaning not given.
