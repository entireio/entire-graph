Use `setup detect` to check for Codex on `PATH`. `setup install codex`
adds the repository guide and its `AGENTS.md` pointer. `setup uninstall codex`
undoes that installation while preserving existing instructions and other
hosts’ settings. Both actions support `--dry-run` and refuse to take over
a block owned by another host. Cancelling at the nested repository warning
leaves files untouched. If the outer path contains control characters, the
warning explains how to use `--repo` and omits the command.
