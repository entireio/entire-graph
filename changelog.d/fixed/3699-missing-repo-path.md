A `--repo`, or `ENTIRE_REPO_ROOT`, that does not exist or names a file now
fails every command with `<path>: no such directory` and exit 1 before any
repository work. `stats` and `cache prune --dry-run` used to succeed on it,
`cache prune` against the cache it would have used without the repository,
and the other commands failed with Git preflight messages that did not say
the path was missing. The path need not be a Git checkout: commands that read
a plain directory still do, and `stats --transcript` or `--sessions-dir`
without `--repo` still works outside a repository.
