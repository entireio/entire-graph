# Agent activation

This page is the reference for `entire graph setup`: what it writes, how
reruns behave, how Claude inheritance is handled, how to verify that a coding
agent loaded the guide, and how to recover from invalid instruction files.
For the named installer, see [Codex](#codex). Run `entire graph setup --help`
to see the actions and flags supported by your installed version.

See [the coordination contract](agent-coordination.md) for generation-time mode
selection, read-only previews, legacy-guide migration, and configuration removal.

## What `setup` writes

Activation is per repository. From the repository root:

```sh
entire graph setup --repo .
```

Without `--repo`, `setup` uses the repository Entire reports, else the nearest
directory holding `.git`. The home folder is never taken that way: when it is a
git work tree (dotfiles) and `setup` runs in a subfolder that is not a
repository itself, `setup` refuses, names the folder, and writes nothing. Pass
`--repo ~` to install there anyway.

Standard setup manages three repository paths, plus one per-user Claude Code
settings file:

- `.entire/agent-guide.md`: the complete operating guide for coding agents.
  It is regenerated on every successful run, so manual edits do not survive.
  Its content is identical to `entire graph agent-guide` output. When the file
  being replaced holds text this version of `setup` does not write (hand edits,
  or another version's guide), the row says it overwrote edits.
- `AGENTS.md`: the canonical cross-agent entry point. The command creates the
  file if absent, appends one managed block if no block exists, or replaces the
  existing managed block while preserving other content. Marker lines inside a
  fenced (backtick or tilde) or indented Markdown code block are a sample of the
  block, not the block: `setup` leaves them byte for byte and, if they are the
  only markers, appends a real block after the file's content.
- `CLAUDE.md`: a Claude Code entry point whose managed block is selected from
  the repository's existing instruction-file topology.

`AGENTS.md` and `CLAUDE.md` must be UTF-8 text: a file with a UTF-16
byte-order mark, a NUL byte or invalid UTF-8 is refused before anything is
written, because appending the UTF-8 block would corrupt it. A file that
already holds the rendered bytes is not rewritten, or even opened for writing,
so a second run keeps every inode and succeeds on read-only files. A managed block that differs only by blank lines at its edges (as a
Markdown formatter adds) or by CRLF line endings counts as current and is kept.
- `.claude/settings.local.json`: a Claude Code `SubagentStart` hook running
  `entire graph hook claude-subagent-start`. In a linked worktree
  (`git worktree add`) Claude Code reads this file from the main checkout's
  root, so `setup` looks for and writes the hook and the status line there and
  says so; on Windows, or when the main checkout, its `.git` or its `.claude` is
  not owned by you, it uses the worktree's own file, as Claude Code does. When
  the main checkout is your home folder, `setup` also uses the worktree's own
  file, because it never writes into the home folder unless `--repo` names it. When
  the Entire CLI started `setup`, it also runs the registered hook command
  through `PATH` once and warns when no `entire` is found or the
  `entire graph` it reaches answers with no directive or another version's: the
  registered command discards errors, so that case is otherwise silent. Claude Code's built-in Explore and
  Plan subagents do not load `CLAUDE.md`; the hook adds a short graph directive
  (the guide's command lines, under 1 KiB) to every subagent's context, and
  prints nothing outside a git work tree. The file is intended to stay per-user
  and untracked:
  existing keys and hooks are preserved, the hook is added once, and a rerun
  leaves the file unchanged. `setup` refuses, before writing anything,
  settings that are not a JSON object, and a `.claude` or settings file that is
  a symlink, hard link or other non-regular file. `--no-claude-hook` skips the
  hook. To remove the hook, delete its `SubagentStart` entry.

  If you choose it, the same file also gets the Claude Code status line, a
  `statusLine` whose command is `entire graph statusline`: this session's
  estimated graph tokens, never prices, the indexed graph's size when HEAD is
  indexed (`N nodes | M edges`, as `entire graph index` reported them), and
  how far behind HEAD the index is.
  It is opt-in. When stdin and stdout are both terminals, `setup` asks
  `[y/N]` and installs only on `y` or `yes`; otherwise it installs only with
  `--statusline`. It does not ask when ours is already installed (the row says
  `unchanged`), or when another status line is set. A project-local status
  line overrides the shared and user ones, so when
  `.claude/settings.local.json`, `.claude/settings.json` or the user's
  `settings.json` (in `$CLAUDE_CONFIG_DIR` when that is set, else `~/.claude`)
  already defines another, `setup` keeps it, writes nothing, and says so.
  `--statusline` installs ours anyway, overriding a shared or user status line
  in this repository only; a status line already in `settings.local.json` is
  never replaced, except a legacy line that runs only
  `scripts/entire-graph-statusline.sh` (the path alone, or after `sh` or
  `bash`), which `setup` names with the command to switch to and
  `--statusline` replaces. A command that does anything else around the script
  is your own wrapper and is kept. If one of those files cannot be
  read (not JSON, or in the repository a symlink, hard link or other
  non-regular file, which is never followed), `setup` skips only the status
  line and says why; `--statusline` installs it anyway. A leading UTF-8 BOM in
  `.claude/settings.json` and the user's `settings.json` is accepted. Unless the
  status line is chosen, `setup` never refuses a malformed
  `settings.local.json` on its account. `--no-statusline` skips this step
  without reading any settings. A skip never removes a status line installed
  earlier; to remove it, delete the `statusLine` key.

When `.claude/settings.local.json` exists after `setup` and no ignore rule in
the repository matches it, `setup` appends `/.claude/settings.local.json`
(anchored at the project's path in the work tree) to the repository-local
`.git/info/exclude`, which is never committed, and says so. A `.gitignore`
entry, an existing exclude line or a nested rule is left alone. Claude Code only
adds its automatic ignore when Claude itself writes the file; see the official
[local-settings rules](https://code.claude.com/docs/en/settings). Git's global
excludes file is not consulted, so a rule that lives only there still gets the
repository-local entry.

On macOS/Linux the hook uses a POSIX shell wrapper. On Windows it explicitly
selects PowerShell, with syntax supported by PowerShell 5.1 and later, so it does
not require Git Bash. The PowerShell wrapper starts `entire.exe` without a
console window. For a command shim it runs PowerShell without a window and
invokes the resolved shim there. Rerunning setup upgrades the previous
generated PowerShell command in place and leaves custom commands alone.
Both wrappers suppress errors from missing or older Graph binaries and
return success. See [Windows verification](windows-verification.md) and
[Claude’s hook shell selection](https://code.claude.com/docs/en/hooks#command-hook-fields).

The status line command setup writes, when chosen, is the bare
`entire graph statusline` on every OS, with no `shell` key and no wrapper: on
Windows Claude Code runs it through Git Bash when installed, else PowerShell,
and neither wrapper syntax works under both. The Claude Code plugin does not
turn it on. The subcommand fails open itself, printing nothing on any error or
outside a checkout, and an older binary's "unknown command" goes to stderr,
which Claude Code does not render.

The direct managed block contains a pointer to the generated guide. Its
identifying lines are:

```markdown
<!-- entire-agent:begin -->
...
@.entire/agent-guide.md
<!-- entire-agent:end -->
```

A client that resolves `@` imports loads the guide into context. A client that
treats the block as plain text still receives an instruction to read
`.entire/agent-guide.md` before exploring code.

## Claude inheritance

`AGENTS.md` always receives the direct guide pointer. Whether `CLAUDE.md` gets
one depends on how that file already reaches `AGENTS.md`:

- If a distinct `CLAUDE.md` contains a live standalone import whose path
  resolves to the root `AGENTS.md`, it needs no managed block. `setup` adds none
  and removes one left by an earlier run. The user's `AGENTS.md` import remains
  in place, and the guide is not imported directly a second time.
- If that import is absent or cannot be identified safely, `CLAUDE.md` receives
  the direct guide pointer. Removing or adding a live `AGENTS.md` import and
  rerunning `setup` adds or removes the managed block accordingly.
- If `AGENTS.md` and `CLAUDE.md` resolve to the same regular file through a
  symlink or hard link, the shared file receives the direct block once. The
  link topology is preserved.

Import detection recognizes standalone relative or absolute paths that resolve
to the root `AGENTS.md`. A different case, such as `@agents.md`, counts when
the filesystem opens the same file for both names. Mentions inside inline code, fenced or indented code,
HTML comments, or the managed block do not count. Ambiguous Markdown keeps the
direct pointer rather than assuming inheritance. `setup` does not create
or remove the user-owned `AGENTS.md` import itself.

## Preflight and rerun behavior

Before its first write, `setup` inspects both instruction paths, reads
each distinct file, validates the marker layout, and renders all managed
content from that validated snapshot.

Each path must be missing or resolve to a regular file. Symlinks to regular
files are supported, with the target written either relatively or as an
absolute path, as long as it stays inside the project root; a symlink that
resolves outside is refused and nothing is installed. Staying inside the project
root is necessary but not sufficient: a symlink that lands inside a git
directory — `.git` at any depth, including a nested checkout's and a linked
worktree's `.git` pointer — is refused as well. `.git` is inside the project root
but is not project content, and no instruction file belongs there; writing a
managed block into `config` or a hook would corrupt the repository rather than
configure an agent. The git directory is recognised by its structure rather than
by its name, so a repository whose administrative directory is not called `.git`
— `git init --separate-git-dir=admin`, or a checkout driven by `GIT_DIR` — is
covered by the same refusal.

The landing must also be an agent-instruction file. An alias exists so that
`AGENTS.md` and `CLAUDE.md` can share one instruction file, so a target that is
markdown by extension, or a rules file such as `.cursorrules`, is written; a
target that is some other existing file — a `Makefile`, `.envrc`, or
`.github/workflows/ci.yml` — is refused rather than having a managed block
appended to it. A target that does not exist yet is still created, which is what
the dangling-alias case below relies on, and a target this command wrote on an
earlier run stays writable whatever it is named. Hard links are supported only
between `AGENTS.md` and `CLAUDE.md`, which may share one inode and are updated
once. The generated `.entire/agent-guide.md` guide must remain a distinct file.
A managed target whose inode carries any other name is refused before anything
is written, because an inode's other names cannot be read back from the file —
`ln .git/config CLAUDE.md` resolves to `CLAUDE.md`, spells no `.git` component and looks like an
ordinary regular file — so a second name that reaches `config`, a hook or a
build file cannot be told from a harmless one. Share an instruction file through
a symlink instead. A directory, named pipe,
socket, device, or other non-regular target is rejected with its type named in
the error. A dangling alias between `AGENTS.md` and `CLAUDE.md` is supported;
the shared target is created and updated once.

A relative symlink target may not step above the project root and later
re-enter it through another alias. On Windows, a UNC target whose share cannot
be matched to the repository's own UNC spelling is refused before it is probed;
this means a mapped-drive checkout must use that mapped-drive spelling rather
than an UNC spelling of the same directory. A Windows reparse target is also
refused when its authoritative NT spelling cannot be represented without
changing meaning in the confined relative operation. This includes raw
alternate separators, absolute NT dot components, trailing dots or spaces, and
non-DOS device namespaces; an informational extended-path display name alone
does not change the target Windows resolves.

Each distinct file must contain either no shared Entire agent marker tokens or exactly
one begin marker followed by one end marker. Legacy Graph and Brain marker pairs
are independently validated and migrated. The parser skips marker examples
in closed fenced and indented code blocks. An unclosed fence can make the
replacement range ambiguous and stop installation.

If either path or marker layout fails preflight, the command stops before
creating or changing `.entire/agent-guide.md`, `AGENTS.md`, or `CLAUDE.md`.
Preflight validates the current inputs, not future write access. Installation is
not one transaction across the guide and settings files. A later permission,
disk-full, or concurrent-change error can leave the guides installed without the
hook or a chosen status line. The command returns an error; fix its cause and
rerun to finish, or rerun with `--no-claude-hook --no-statusline` to keep only
guide activation without being asked about the status line. Existing settings are not
rolled back over a concurrent writer's changes.

After preflight succeeds, a rerun:

- regenerates `.entire/agent-guide.md`;
- appends a block to an unmanaged instruction file;
- replaces one valid managed block in place;
- preserves all content outside the managed block; and
- produces byte-identical files when no inputs have changed.

### Previewing and checking an installation

For a [named Codex installation](#codex), check it with
`entire graph setup install codex --repo . --dry-run`. A current installation
reports `no changes`. The standard checks below also require Claude Code
integration and can report a Codex-only installation as stale. Running the
standard repair command transfers ownership to standard setup.

`entire graph setup --repo . --dry-run` runs the same checks and decisions as
a real run and lists every file and directory that run would create or change,
including `.claude/settings.local.json` and the clone's `info/exclude`, then
writes nothing. A repository `setup` refuses is refused with the same error.
The dry run never asks about the status line; pass `--statusline` or
`--no-statusline` to include that decision.

`entire graph doctor --repo .` fails when the guide, `AGENTS.md` or `CLAUDE.md`
is missing or stale (the dry run would change something), when the Claude Code
hook is missing from the settings file Claude Code reads (in a linked worktree,
the main checkout's), or when the hook command does not answer with this
build's directive through PATH. A hook rewritten to name another program is
never run, because the settings file can come from the repository: doctor
reports it as unverified, or as a problem when that program is missing. It also fails when the Rust engine is missing
or does not start, and warns when PATH holds more than one `entire`.

### Recovering from invalid instruction files

The error names the file and the condition that blocked the run. To recover:

1. Back up `AGENTS.md` and `CLAUDE.md`.
2. Replace any directory or other non-regular target with a regular file, or
   move it aside if the instruction file should be created.
3. In each regular file, keep either zero tokens for each managed marker family or exactly
   one complete begin/end pair in that order, counting only markers outside
   fenced and indented code blocks. Markers shown in such a code block are left
   alone; reword marker strings shown in inline code, HTML comments or block quotes.
   A code fence that is never closed runs to the end of the file, so `setup`
   refuses a marker inside one, or a block it would have to append inside one,
   until the fence is closed.
4. Preserve user-owned text outside the intended managed block.
5. Rerun `entire graph setup --repo .` and confirm that each independent
   instruction file contains one managed block. A `CLAUDE.md` that imports
   `AGENTS.md` contains none.

## Removal

For a [named Codex install](#codex), use `entire graph setup uninstall codex`.
That completes removal for Codex. Leave other hosts' settings in place.

Standard setup and older installs require manual removal. To keep Brain active,
remove only `graph` from the activation metadata's `enabled` list and
regenerate with Brain as described in the
[coordination contract](agent-coordination.md#preview-and-lifecycle).
To remove all activation, delete `.entire/agent-guide.md` and any legacy guide
redirects. Remove the managed block, including its marker lines, from each
independent `AGENTS.md` and `CLAUDE.md`. Delete directories and instruction files
only if otherwise empty.

When removing the standard Graph integration, also check
`.claude/settings.local.json`.
Under `hooks.SubagentStart`, remove the command hook that runs
`entire graph hook claude-subagent-start`, including its shell wrapper. Remove
its matcher group if that leaves the group empty. Keep unrelated commands,
hooks, and settings. If `statusLine` runs `entire graph statusline`
or the legacy `scripts/entire-graph-statusline.sh`, remove that key too.
`--no-claude-hook` and `--no-statusline` skip installation and leave existing
entries in place. Start a fresh session to load the updated configuration.

## Working-tree queries

Interactive queries use the working tree by default. They can reuse a committed
snapshot after verifying the file list and raw bytes against HEAD. The installed guide explicitly includes `--head` for
committed-tree queries. Drop it when uncommitted changes affect the answer.
See the [operations cache guide](operations.md#working-tree-queries).

## Client notes

### Codex

Codex reads the root `AGENTS.md`. If you already ran standard setup, its
managed block points Codex to the shared guide. For Codex alone, use the
named installer.

```sh
entire graph setup detect
entire graph setup install codex --repo . --dry-run
entire graph setup install codex --repo .
```

`detect` checks for the `codex` executable on `PATH` without running it.
You can explicitly install or remove instructions even on a machine without
the executable. The installer inherits the repository's guidance mode and
touches only `AGENTS.md` and `.entire/agent-guide.md`. Codex needs no hook
or timeout. Start a fresh session to read the instructions.

```sh
entire graph setup uninstall codex --repo . --dry-run
entire graph setup uninstall codex --repo .
```

The live managed block carries a versioned ownership comment when setup
changes files. Keep that comment intact with the block. Uninstall restores
the original bytes, including the original line endings and whether the
last line ended in a newline. If you add text after the block, uninstall
keeps a line break where needed to separate your instructions. It keeps a
pre-existing pointer and an already active Graph guide.
If installation added Graph to a generated Brain guide, uninstall restores
the original guide. It removes a newly created file or directory only when
no foreign content remains. A subsequent standard setup replaces the
annotated block and takes over the shared instructions. Without a live
ownership comment, named uninstall leaves the files alone. If another host
owns the live block, installation and removal both stop without writing.

Both actions refuse linked targets. Use standard setup to migrate legacy
blocks. A named install needs a complete generated guide if one already
exists. An activation comment alone is insufficient. LF and CRLF checkouts
are supported. If the ownership comment, managed instructions or owned guide
have changed, save your edits and restore the installed version before
retrying removal. A dry run lists the paths the action would create, update
or remove.

### Claude Code

Claude Code loads the repository's `CLAUDE.md` at session start and resolves
live `@` imports. The managed direct pointer loads `.entire/agent-guide.md`.
When `CLAUDE.md` already imports `AGENTS.md`, it gets no managed block, which
avoids a second direct guide pointer.

A session opened before activation does not see the new files. Start a fresh
session or task in the repository after running `setup`.

### Other clients

Clients that read a root `AGENTS.md` encounter the direct pointer text. Clients
that do not resolve `@` imports must follow the written instruction and read
`.entire/agent-guide.md` themselves. Whether they do so depends on the client
and model, so verify the behavior rather than assuming it.

## Verifying the activation chain

Each layer has an observable check:

1. **Installation.** `entire version` and `entire graph version` both succeed.
2. **Files.** For Codex alone, confirm `AGENTS.md` points to
   `.entire/agent-guide.md` and that
   `entire graph setup install codex --repo . --dry-run` reports `no changes`.
   For standard setup, check all three paths. Each independent instruction
   file has one live marker pair, and
   `diff <(entire graph agent-guide) .entire/agent-guide.md` is empty. If
   `CLAUDE.md` imports `AGENTS.md`, confirm it has no managed block.
3. **Instruction load.** Start a fresh agent session and give it a
   code-location task. The client-side signal depends on the client; behavior
   is checked in the next step.
4. **Adoption.** For a code-location task, the agent runs a Graph query with
   `--profile full --head --format agent --max-context-bytes 4096`. Combined
   mode runs the Brain brief first. Later code and relationship questions
   also go through Graph.
5. **Grounding.** Claims cite inspected source and executed focused verification.
