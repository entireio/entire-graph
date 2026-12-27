# Check an import boundary

Build `graph-check` from source beside the Rust companion. The standalone
command is separate from the installed plugin. It enforces one rule per run
on the local working tree using the full profile.

From the repository root, try the included example. The UI may use a public
interface but must never import the storage implementation directly.

```sh
mise run build:rust
go build -o graph-check ./cmd/graph-check
./graph-check --repo cmd/graph-check/testdata/layers --from ui --forbid-import storage
```

This prints `"ui/panel.ts" -> "storage/db.ts"` on stdout and exits 5.
Change `--from ui` to `--from ui/safe.ts` and it exits 0 with empty stdout.
That file imports `storage_public/label.ts`, which imports `storage/db.ts`
in turn. Both runs report `W_WORKTREE_SNAPSHOT` on stderr.

## Rule paths and output

`--repo` defaults to the current directory. Both rule paths are required.
Use a repository-relative file or directory with forward slashes, or `.`
for the whole repository. Matching is case-sensitive and respects directory
boundaries. Colons within names such as `ui/panel:v2.ts` are valid. Drive
prefixes such as `C:` and backslashes are rejected on every platform.

The check follows direct `IMPORTS` records between indexed files, including
imports attached to symbols. External or unresolved targets and indirect
paths do not count. A pass covers only imports the graph records.

Each violating file pair appears once on stdout in sorted order, with both
paths quoted. Help, all provider warnings and relevant partial failures go
to stderr. A warning about the working tree or a deliberately ignored file
does not by itself change the exit status.

## Exit status

Coverage is always strict. The first applicable condition determines the
exit status.

1. Invalid arguments, analysis errors or failed writes to stdout or stderr
   (including closed pipes) exit 1.
2. A recorded violation exits 5 even if coverage is incomplete.
3. An incomplete inventory exits 4. A file limit, an unreadable directory
   or ignore policy, a skipped mount or incomplete Git directory discovery
   can hide files in either scope. The check cannot report a path absent
   in this case.
4. With a complete inventory, a path matching no indexed file exits 2. The
   check identifies missing paths alongside any relevant parse failures.
5. A remaining partial failure affecting either side of the rule exits 4.
6. Otherwise the check exits 0.
