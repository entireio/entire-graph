# Operations

Entire Graph is a local Entire CLI plugin. This page covers installation
channels, the cache, and the release tooling used to build archives.

## Installing

The supported installation is from the plugin index:

```sh
entire plugin install graph
entire graph version
```

Update an indexed installation with:

```sh
entire plugin upgrade graph
entire graph version
```

To install a local development build instead, use:

```sh
scripts/install-local.sh
```

The script builds `./standalone-graph` and `./entire-graph`, installs the CLI with `entire plugin install
./entire-graph --force`, prints `entire graph version` and verifies a real parse through the
installed command. The CLI embeds the worker so both linked and copied
installations work. The script fails before
writing anything if the parent `entire` CLI is not on `PATH`. The helper
injects `git describe --tags --always --dirty` as the version. A raw `go build`
without version linker flags reports `dev`.

## Requirements

- The Entire CLI (0.10.0 or later) must be on `PATH`.
- Git 2.36 or later must be on `PATH`; committed-tree readers use its
  single-session `cat-file --batch-command` protocol.
- Building from source requires Go 1.27.5 or later with CGO, stable Rust,
  Cargo, Python 3.9 or later and C and C++ compilers. See the
  [Rust engine guide](rust-engine.md) for build and rollback instructions.
- Local release builds require `tar` for non-Windows archives, `zip` or `7z`
  for Windows archives, and either `sha256sum` or `shasum`. Signing additionally
  requires `cosign` or `gpg` and a configured local key.

## Cache

Queries build a snapshot of the repository graph and cache it as compressed
derivative state. Nothing in the cache modifies repository files (a cache root
inside the work tree adds one line to the clone-local `.git/info/exclude`, see
below), and deleting
the cache directory costs a rebuild, nothing else.

### Location

The cache root is resolved in order: `--cache-dir`, then
`ENTIRE_PLUGIN_DATA_DIR`, then the per-user cache directory (`entire-graph`
under the OS user cache path). The per-user fallback applies to `def`, `query`,
`neighbors`, `impact`, `index`, `health`, `store`, `context`, `snapshot`, `symbols`,
and `edges`. Of the interactive commands, only `explain` stops at
`ENTIRE_PLUGIN_DATA_DIR` and
rebuilds when neither the flag nor the variable is set. Repositories and
worktrees sharing a cache root use keys to separate entries.

For these repository commands a relative cache path, from the flag or the
variable, is resolved against the checkout's top level rather than the
directory the command runs from or a subdirectory named by `--repo`, so
`index` at the root warms `query --repo ..` run from a subfolder. A cache root
inside the repository's work tree is added to the repository's `info/exclude`
(the common one for linked worktrees): `git status` stays clean and working-tree reads never index cache files as source. That
file is local to the clone and never committed. Checkouts whose Git metadata
the provider refuses get no entry. `statusline` resolves a relative cache path
against the session's checkout; `stats` takes it as given.

The caller-selected cache root is the filesystem trust boundary and may itself
be a symlink. Beneath it, Entire Graph owns the family and version directories;
each must be an ordinary, non-redirecting directory. A symlink, a Windows
junction or mount-point reparse entry, or a component swapped while it is opened
is refused even when its target would remain inside the cache root. This
intentionally excludes in-root aliases that older versions followed. To
relocate a cache, point `--cache-dir` or `ENTIRE_PLUGIN_DATA_DIR` at the backing
directory, or make the cache root itself a symlink rather than linking a family
or version below it. Best-effort query caching treats a refusal as a cold path;
`index`, whose purpose is durable prewarming, reports the persistence failure.
These checks cover path entries supplied by a repository and substitutions
observed while a component is opened. They do not claim resistance to another
running process with permission to rename an already-opened directory: `os.Root`
continues using that directory object after a move, and portable Go cannot pin
its lexical ancestry. Such a process can already move existing cache artifacts
through the same writable namespace.

### Two cache families

- The **search snapshot cache** backs committed-tree lookups by `query`,
  `def`, `explain`, `neighbors`, and `impact`, as well as `index` and `health`.
  Working-tree queries can reuse verified entries. The associated SQLite
  [store](store-contract.md) serves read-only `store` and `context` requests.
- The **provider records cache** backs the bulk streams (`snapshot`,
  `symbols`, `edges`). If the requested stream is missing, Graph can emit
  its records from a complete committed search snapshot built by `index`.
  It restores provider order and refreshes the commit and history before
  emission. This works for native and compact NDJSON. SCIP needs additional
  reference positions and builds directly. `--worktree` and `--no-cache`
  streams bypass both caches.

Targeted `edges --to/--from/--relation` requests honor `--cache-dir` and reuse the
same unfiltered `edges` entry. A hit filters its records without changing the
matching output bytes. An unreadable entry or a record that cannot be decoded
falls back to a matching complete index or a fresh build before any cached
prefix is printed. A successful bounded capture of a fresh build replaces
the damaged entry.

### Private ignore rules

Use `.git/info/graphignore` at the repository root to exclude paths without
committing a rule. Linked worktrees share the file in Git's common directory.
For rules across repositories, use `$XDG_CONFIG_HOME/entire/graphignore`
or `~/.config/entire/graphignore` when `XDG_CONFIG_HOME` is unset or relative.
Both files are optional. Use UTF-8 and the same patterns as `.graphignore`.
The checkout file stays relative to its checkout root even when `--repo`
selects a subdirectory. For example, `/pkg/scratch/` excludes that directory
with either `--repo .` or `--repo pkg`. A nested checkout uses its own file.
User and explicit rules are relative to the selected directory.

These are private caller rules. They apply in both working-tree and committed
views and are omitted from repository exclusion reports. The user file
overrides repository rules, then the checkout file overrides the user file.
Built-in credential exclusions still apply. All repository graph readers
accept repeatable `--ignore-file` and `--include-file` overrides, in that
order. Relative flag paths resolve under `--repo`. A missing explicit file
is an error. Use an include file to reopen paths inside an excluded directory.

### Skipped walk inputs

The working-tree walk skips named pipes, devices and directories in place of
ignore files or manifests such as `go.mod` and `package.json`. It also skips
links in place of repository ignore files. If a nested `.gitignore` could
block file discovery, the provider switches to its bounded filesystem walk
before asking Git to list untracked files. A symlink in place of a nested
`.gitignore` on Unix does not require this fallback. The safety check still
visits excluded directories, but special inputs found only there do not
produce skipped-input warnings.

When a pattern fails to compile, the remaining rules in that file still
apply. The warning names the file and up to eight affected line numbers,
then counts additional failures. This includes rules in `.git/info/exclude`
and in files excluded from indexing. Skipped inputs and invalid patterns
degrade completeness in lookups and snapshot summaries. If the filesystem
walk cannot read a regular nested policy, it omits that subtree because its
exclusions are unknown. Encoding requirements for Graph rules and the
existing file and rule limits still apply.

### Subprocess deadlines

Git probes and single-object reads have 15 seconds. Listings, tree searches,
attribute checks, history and diff scans, persistent batch readers and
analysis engine processes have 15 minutes. For a streaming scan the limit
includes time spent consuming its output. Engine and hook probes have 10
seconds. An isolated benchmark worker has 30 minutes. An earlier caller
deadline still applies.

If a process reaches its deadline, the host stops it and fails the request
with the program name and time limit. It closes streaming pipes on
cancellation and allows up to one second for inherited output pipes to close.

### What a cache entry is keyed on

A search-snapshot entry is a function of: the cache format version, the
repository identity (derived from the Git remote; every remote-less
`local/<name>` checkout shares one identity term), the provider version, the committed `HEAD` tree hash, the profile, the parse-size
and file-count limits, any file-subset selection, the paths **and contents** of
`--ignore-file`/`--include-file` inputs in caller order, and the contents of
`.graphignore` and both private ignore files. Change any of these and the
next query builds a new entry. A cache hit requires all of them to match.
A legacy worktree discriminator
remains in the envelope only to reject retired entries; it is not a current key
term because working-tree snapshots cannot receive persistent keys.
[ADR 0002](adr/0002-committed-tree-cache-key.md) records why the key is total
over graph-shaping inputs.

The checkout path is not a key term, so every worktree and clone at the same
tree shares one entry. The checkout-relative scope is: a `--repo <subdir>` run
indexes only that subtree, so it is keyed on Git's prefix for that directory
and never shares an entry with the repository root, or with another
subdirectory. On a hit the loader rewrites what is specific to the
checkout serving it: `repo_root` (which `def`, `neighbors`, and `impact` read
source through), the commit, and, for a remote-less checkout, the
`local/<name>` namespace in every symbol and file ID.

For direct SQLite access, run `graph index --head` once per local namespace.
A shared snapshot hit can still write a [store](store-contract.md#store-key)
with the checkout's IDs. `graph context` can also translate the shared
store's IDs when that checkout has no separate store yet.

A provider-record entry binds the same graph-shaping inputs plus the exact
commit and output mode, keyed on the full repository key. Its header line's
`repo_root` is the portable `"."` (see
[snapshot-format.md](snapshot-format.md)); an entry an earlier build stored with
an absolute root is rewritten to `"."` when it is replayed. Exact commit identity is required because the cached
opaque NDJSON header records it; unlike a structured search snapshot, that
stream cannot be safely restamped on a same-tree cache hit.
Full-profile record entries also bind the captured co-change evidence from the
available local history. Full and shallow clones at one commit can expose
different history; deepening a clone must not replay its earlier history. An
unavailable history view remains private to that checkout. The transaction uses
the same captured evidence for its key and build, so a history change during
construction cannot poison another history view.

A cache hit is a reuse signal, not a latency guarantee. Full-profile search
hits refresh co-change relations from at most 256 local commits so a different
available history cannot supply stale edges. A failed or canceled refresh is a
miss, rather than a reported hit with silently removed history relations.

On a complete index hit, `query --head` can select and rank files from a
private [text index](trust-and-security.md#what-it-writes). Per-file
filters rule out impossible matches. The matcher checks the remaining
text, including comments and literals, before counting a hit. Files
that need source redaction use their masked text for both filtering and
ranking, so a possible match can be checked without reopening the blob.
The same index supplies identifier uses and context blocks. A missing
or damaged index falls back to the regular source readers. The text
index works with the SQLite store enabled or disabled.

On a complete SQLite store hit, `query --head` reads the file inventory and
selects candidate files before loading their symbols. Narrow selections use
the relation endpoint index. Broad selections scan relations in order and
decode evidence only for retained edges. This keeps memory use sensitive to
how much of the repository matches. With `--index-all-files`, a compatible
store loads symbols in batches and follows relations on demand. Older stores,
checkout identity rewrites and failed batch reads can require the full
snapshot. The search cache format is now v62. The first build creates
a new entry and store. Unchanged per-file extraction packs remain usable.

A cold `query --head --index-all-files` can also use this batched path
when the complete build spills to disk and publishes a usable SQLite
store. It still reports a cache miss. If the store cannot be used, Graph
can load the records into memory to answer the query.

### Working-tree queries

Interactive queries default to the working tree. Graph compares the provider's
file list and hashes the raw bytes of each input against a pinned HEAD tree.
It also checks ignore policy and manifests used for import resolution. A match
uses the committed cache and store for the selected engine and options.

For body-only edits, Graph can reuse parsed declarations from a complete
committed entry. It verifies the edited files’ signatures, owners, imports,
exports and other declarations, then rebuilds relations from the selected
sources. The overlay lasts for one request. Graph never stores working-tree
bytes in the committed cache. A changed interface, inventory or policy,
missing parser metadata, an edit outside the selected corpus, or uncertain
verification triggers a fresh build. The overlay accepts up to 32 edited
files and 4 MiB of combined old and new source.

An overlay reports a cache miss and carries the usual working-tree warning.
JSON responses report execution separately under `stats.worktree_overlay`
for `query` and `worktree_overlay` for `def`, `neighbors` and `impact`.
`files_reparsed` and `files_reused` count file-level entity extraction.
`resolution_files` counts the selected inventory passed to the resolver.
Resolution can include further source and scope scans. Use `--no-cache`
to force a fresh comparison.

Git status can invoke conversion filters and conceal raw edits. Graph avoids
it and repeats verification on each request. See
[ADR 0005](adr/0005-verified-working-tree-reuse.md). Use `--head` to read
committed objects directly and skip verification.

### Prewarming with `index`

`entire graph index` builds and verifies one committed snapshot. Both
`--head` and verified working-tree queries can reuse it with the same engine,
profile, cache directory, ordered ignore/include inputs and unchanged
repository and private ignore files. The default profile is `full` for
`index` and `fast` for `query`. The installed agent guide explicitly asks
for `--profile full --head --format agent --max-context-bytes 4096`, so its
queries can reuse the default `index` entry. Drop `--head` when the answer
depends on uncommitted changes.

To verify prewarming on generated files, pass the path to the built CLI.
On a filesystem that updates access timestamps, add `--check-reads` to
check the returned paths against actual worktree and Git blob reads.
The probe calibrates both kinds of read in a disposable repository.
It reports distinct files and loose Git objects read by each command,
including a repeat `index`. It prints the cache and read failures together
before exiting nonzero so the same command can diagnose an older build.

```sh
python3 scripts/benchmark-warm-index.py --binary ./entire-graph --check-reads
```

For measurements, use an otherwise idle machine and a release build of
the companion. Keep the file-access probe separate from these runs.

```sh
python3 scripts/benchmark-warm-index.py --binary ./entire-graph --measure --runs 3
```

The script creates separate repositories of 1,000, 3,000 and 10,000 Go
files. Each has one named function, its caller and independent functions
in the remaining files. It builds one full-profile index per repository,
checks the three exports and warms each lookup once. Each round starts
fresh CLI processes for `query`, `def`, `neighbors` and `impact` with
`--head --profile full --format json`. The query searches for
`FindQuartzSpindle` with `--top-k 8 --max-context-bytes 4096`.
The script checks the answers and cache hits outside each measurement.
It prints raw wall-clock samples and medians as JSON and exits nonzero
if the 3,000-file query median reaches 0.8 seconds.
See [warm lookup measurements](#warm-lookup-measurements) for the
three-round comparison and the observed CPU load.

On a new tree, the native indexer can reuse declarations from the previous
index across commits and branches. A local pack under `extraction/v3-<core identity revision>`
matches each path, language, that language's identity revision and SHA-256 of the source bytes within the same
repository, engine and index settings. It also retains type parameter scopes and Go
value references before target lookup. Files with diagnostics, registration aliases
or unsupported private metadata may need a fresh parse. Spooling builds skip
this optimization. Each repository and engine/settings variant keeps one
uncompressed pack with up to 192 MiB of payload plus framing. Allow room
for a second copy during atomic replacement. The previous 64 MiB pack
used gzip, so disk usage can grow by more than three times. Cache pruning
removes old variants.

For a full native index, the pack also stores outgoing relations in file and
pass order. Go and Rust edits can reuse unchanged files when their declaration
and lookup digests match. The lookup digest includes names with no candidates.
Shared inputs such as method sets and module metadata can invalidate multiple
files. An unchanged Python or Markdown file can replay its file passes while
the other languages stay unchanged. Editing a language outside Go and Rust
requires full resolution. Global passes, the ordered reducer and commit
history still use the current inventory.

`files_resolved` counts parsed files whose file passes ran. It includes files
outside the replay set. `resolution_fallback` reports full resolution when
the pack is missing, incompatible or bypassed, including on a cold or forced
build. A complete snapshot hit reports zero files resolved and no fallback.

If `index` is interrupted, rerun it with the same tree, profile, cache
directory and file policies. Native builds with per-file reuse save completed
declarations as they parse, up to 192 MiB in a private journal. The next run
checks each frame, discards a torn tail and parses any missing files. It
still resolves relations and publishes a complete snapshot. Use `--force`
to start over. A query that would build the same complete index first waits for a live
builder and checks for its published result. If a journal remains, the
query explains how to resume. Bounded selections can still run independently.
An ordinary build error clears the journal.

Piped stderr receives one line per phase and periodic updates during a
build. After two seconds of parsing, `parse_eta` estimates remaining parse
time from completed files. Linking and publication take additional time.
Stdout keeps the selected output format. Slow readers may miss updates,
including the final progress line if stderr stays blocked at shutdown.
Redirecting stderr to the same file or pipe as stdout suppresses progress.

The text summary and JSON `files_reused` count reused files.
`files_not_reused` lists the remaining paths and reasons, including files
retained for inventory only. The terminal shows a bounded sample and points to JSON for the full list. A complete hit reports all files and sets
`index_cache_hit`. Partial reuse leaves that flag false. `--force` bypasses
both reads and refreshes the caches after a successful build.

`phase_timings_ms` measures extraction through the last symbol, resolution
through the last relation (including on-demand syntax scans), serialization
of the snapshot and extraction pack including verification, and SQLite
store publication or repair. Setup, inventory and finalization are outside
these intervals. Run `python3 scripts/benchmark-commit-index.py` after
`mise run build` to compare a one-line commit and a branch switch against
forced builds in a disposable clone. Both cases must take less than a quarter
of the cold index time. Store publication after the edit must take less than one fifth
of the corresponding forced publication.

The index summary reports SQLite publication in `store_publication`. A
`full` write builds every file, external, symbol and relation. The optional
`reason` identifies the fallback, including an error if a transaction failed. An
`incremental` write starts from a private copy of a compatible preceding
store and updates changed records in snapshot order. `records_written`
counts new or replacement rows, `records_kept` counts unchanged rows,
and `records_deleted` includes the old rows of replacements. Counts
exclude metadata and SQL indexes. A `cache_hit` leaves the store alone.
`disabled`, `skipped` and `failed` report why no store was published.
See the [store contract](store-contract.md) for the fallback rules.

A `--head` answer from `query`, `def`, `explain`, `neighbors` or `impact`
names each file it located or quoted that differs in the working tree, with
the run warning `W_HEAD_WORKTREE_DIFFERS` (one per file, in `warnings`, and
printed after the text or agent answer). The code shown for such a file is
the committed version. The check hashes the raw bytes as working-tree
verification does: it runs no Git status or conversion filter, and a
line-ending-only difference does not count. It compares at most 512 files
and 64 MiB per answer; files it could not compare are counted in one
`W_HEAD_DRIFT_UNCHECKED` run warning.

`def`, `neighbors` and `impact` also add the run warning
`W_QUOTED_SOURCE_REWRITTEN`, one per file, when the source they quote from
that file was rewritten before it was shown: credential values masked, bidi
controls or chat-template tokens neutralised (see
[trust-and-security.md](trust-and-security.md)). Like the drift warnings it
is printed after the text or agent answer and never counts toward coverage;
the quoted lines are then not the file's own bytes, so read the file before
using one as an edit anchor.

`index --report <path>` writes a Markdown summary of the built graph for
human review. A filename such as `[read](dest).go` appears as literal text.
The command checks a hidden checksum before refreshing a generated report.
For earlier reports without a checksum, it checks the metadata, table order,
row formats and totals. Incomplete tables and inconsistent counts block the
write. Edits that still form a valid earlier report can be indistinguishable
from generated text.

To replace an unrelated file or an annotated report, check the path and
pass `--force-report`. This can reuse a warm index. The separate `--force`
flag rebuilds the index and keeps the report overwrite guard in place.

Both `--report` and the record streams' `--output` create missing parent
directories and leave an identical readable file and its modification time
untouched. For a write-only destination, `--output` and `--force-report`
replace the file without comparing contents unless both files are empty.
Without `--force-report`, the previous report must be readable for validation.

For regular files, both options write to a temporary file in the destination
directory and rename it into place only after the write succeeds. A failed
write leaves the previous file intact and removes empty directories created
for that write. Replacing a file preserves its permission bits. New files
respect the process umask.
Read-only files and [the checkout's symlink rules](trust-and-security.md)
remain protected even with `--force-report`.

`--report` requires a regular file even with `--force-report`. For an existing
named pipe or character device such as `/dev/null`, `--output` sends records
directly to the checked destination. The writer never renames or removes
the sink. A failed stream can leave the reader with a partial result.

### Parser limits and partial indexes

Each parsing thread reuses a child process for native grammar calls. The
child receives source bytes and returns an immutable syntax tree. A crash
discards the active file's partial declarations. The next file gets a new
worker. If the provider itself dies, the command reports its exit status.
On Windows, workers share the provider's console when it has one, including
a windowless console. A detached provider starts workers without a window.

The native allocator limits live allocations, including tree transfer
storage, to 128 MiB plus 1 KiB per input byte, capped at 512 MiB.
This allows large, dense source trees while bounding amplification on
small inputs. The worker sends each tree in 64 KiB chunks so it does
not hold a second complete copy. The receiver accepts at most 256 MiB. A process
limit also covers scanner allocations outside that allocator. Linux caps
address space at 768 MiB and Windows caps committed memory at 768 MiB.
macOS checks for resident memory above 640 MiB
every 10 ms while parsing. This sampled guard can overshoot between checks.
A watchdog checks deadlines every 10 ms even when a scanner stops responding.
Each file has five seconds of native parsing per extraction attempt, shared
across masks, recovery and projections. A primary timeout under concurrent
extraction can be retried once alone, for up to eight files in input order.
When a later scan exhausts the remaining time, the provider keeps the
available declarations, including cached ones, and reports `E_PARSE_TIMEOUT`.
Separate relation-phase scans have deadlines of at most five seconds each.

Shared extensions are classified before a binary skip, so a disk image
with a `.vhd` suffix stays outside the inventory. For a binary `.inc` file
within the input limit, the Pascal classifier reads up to 1,024 tokens
even when whitespace or comments extend past the first 1,024 bytes.
Oversized files still use only the captured prefix. The reader checks raw
transport streams for at least three consecutive 188-byte packets with
sync bytes, adaptation or payload flags and evidence of non-text data.
After decoding, a NUL or at least four non-text control bytes making up
more than 5% of the input indicates binary content. These files retain
inventory records with `E_BINARY`. Whitespace and escape bytes are allowed.
Unmarked two-byte code units with a consistent zero high byte and printable
Latin-1 characters or whitespace retain their usual encoding diagnostics
when at least one character is ASCII. If complete, clean UTF-8 lines
account for more than half the bytes, the file is treated as text with
localized damage so declarations on unaffected lines remain available.

A file-level timeout, crash or memory limit leaves a path-specific diagnostic
in the cached result. The affected language reports `status: degraded` in
`completeness.health.languages`. Repository health can still be `unsafe`
when many files failed. Edit the source or run `index --force` to retry.
An unavailable worker prevents publication and produces
`W_SNAPSHOT_NOT_CACHED` on index. A file read error alone does not prevent
caching. Truncated runs remain ineligible for caching.

A cache entry that is present but cannot be
read is rebuilt, and the rebuilt answer carries the run warning
`W_CACHE_ENTRY_REBUILT`, which `index` names in its text summary and lookups
print after the answer.

### Warm lookup measurements

On 3,000 generated Go files, all three warm `query --head` runs with the
updated CLI finished under 0.8 seconds. The median was 0.7301 seconds.
The table compares two CLI builds on the same committed trees.

- Baseline `8f7faf1d97615217ff7e9fc11845ea3af33c9801`
- Updated CLI `38b7245c1edeae238e3c60dd745137d2b3036f75`

Both builds used the baseline's native companion, separate caches and
one warm-up per lookup after indexing. The [benchmark command](#prewarming-with-index)
runs the same [fixtures and answer checks](../scripts/benchmark-warm-index.py)
for one build at a time. For this comparison, each lookup ran on both
builds in succession, alternating which went first across three rounds.
Each process used `--head --profile full --format json` and returned the
expected definition or caller on an index hit.

The machine ran macOS 27.3.1 with 18 physical cores, 18 logical CPUs and
36 GiB of memory. Other heavy jobs were excluded. Lighter activity
continued during a 15-second cooldown and the measurements. Total CPU
use across all cores ranged from 14.1% to 40.2% during lookups, with a
median of 21.1%. The thermal state was fair throughout. Estimated
background CPU use differed by up to 15.4 percentage points within a
pair of runs. The small sample and varying load limit comparisons
between builds to this workload and machine.

Samples are wall-clock seconds in run order, including process startup
and output capture. Indexing, warm-up and validation were outside the
timed interval. All 72 samples are included. Spread is the maximum minus
the minimum before rounding.

| Files | Command | `8f7faf1d9` samples | Median | Spread | `38b7245c1` samples | Median | Spread |
| ---: | --- | --- | ---: | ---: | --- | ---: | ---: |
| 1000 | `query` | 1.3780, 1.4078, 1.3964 | 1.3964 | 0.0298 | 0.5703, 0.5867, 0.5669 | 0.5703 | 0.0197 |
| 1000 | `def` | 0.5934, 0.5801, 0.5875 | 0.5875 | 0.0133 | 0.5118, 0.4938, 0.5013 | 0.5013 | 0.0180 |
| 1000 | `neighbors` | 0.6749, 0.6899, 0.6828 | 0.6828 | 0.0150 | 0.5568, 0.5726, 0.5707 | 0.5707 | 0.0159 |
| 1000 | `impact` | 0.6866, 0.6609, 0.6872 | 0.6866 | 0.0263 | 0.5781, 0.5738, 0.5851 | 0.5781 | 0.0114 |
| 3000 | `query` | 1.8077, 1.7405, 1.7001 | 1.7405 | 0.1076 | 0.7301, 0.7321, 0.6693 | 0.7301 | 0.0628 |
| 3000 | `def` | 0.6679, 0.7016, 0.6837 | 0.6837 | 0.0337 | 0.5807, 0.5692, 0.5718 | 0.5718 | 0.0115 |
| 3000 | `neighbors` | 0.7773, 0.7710, 0.7651 | 0.7710 | 0.0122 | 0.6691, 0.6686, 0.6536 | 0.6686 | 0.0155 |
| 3000 | `impact` | 0.7871, 0.7762, 0.7907 | 0.7871 | 0.0146 | 0.6395, 0.6607, 0.6543 | 0.6543 | 0.0213 |
| 10000 | `query` | 2.9276, 2.8655, 2.8086 | 2.8655 | 0.1190 | 0.9466, 0.8732, 0.8495 | 0.8732 | 0.0971 |
| 10000 | `def` | 0.9202, 0.9380, 0.9249 | 0.9249 | 0.0178 | 0.8308, 0.7820, 0.7718 | 0.7820 | 0.0590 |
| 10000 | `neighbors` | 1.0669, 1.0438, 1.0548 | 1.0548 | 0.0231 | 0.8974, 0.8871, 0.8990 | 0.8974 | 0.0120 |
| 10000 | `impact` | 1.0486, 1.0757, 1.0729 | 1.0729 | 0.0271 | 0.9118, 0.9218, 0.9249 | 0.9218 | 0.0131 |

### Memory and temporary storage

On macOS and Linux, the CLI estimates available memory at startup and
resamples it during indexing and search. It accounts for recent swap activity,
OS pressure signals and, on Linux, visible memory limits on standard cgroup
mounts. Concurrent commands from the same user sharing a temporary directory
divide estimated headroom using advisory locks on an empty
`entire-graph-memory-<uid>.lock` file. The file may remain after exit.

Graph uses this estimate to pace Go garbage collection, size the parser
worker pool at launch and adjust source batches as a query runs. An explicit
`GOMEMLIMIT` takes precedence when lower. This is a soft target for Go memory.
The Rust companion, Git and native parsers also consume memory. A single
large input or the retained graph can exceed available RAM. When the OS
cannot supply a memory estimate, Graph keeps its usual scheduling and GC
settings.

The native resolver shares the parser worker budget. See the [resolution pass
order and benchmark](resolution.md) for dependencies, concurrent work and
output ordering.

For full-profile NDJSON exports with the Rust engine, the CLI streams
symbols and keeps a smaller lookup of the source fields needed for
external endpoints, such as route handlers. Memory still grows with the
number of symbols and distinct relations. The Rust process also retains
its input while resolving relations. SCIP export collects the complete
graph before writing its protobuf output.

For a cold `index` or `health` build, Graph can write symbol and relation
records to a private temporary file while it sorts relation keys and builds
the cache. This also applies to `index --report`, which collects counts by
symbol kind and file as it goes. Allow space for the uncompressed records
on the cache volume. If the file cannot be created, Graph uses the in-memory
path. These decisions preserve file coverage, ranking and cache identity.

On a cache hit, `index` and `health` still validate the SQLite records and
refresh full-profile history. They can discard each symbol and relation
after reading it. A missing or damaged store can be rebuilt from the gzip
entry using temporary storage. Builds with the legacy Go JSON decoder,
checkout identity changes and unavailable temporary storage can still
require a full snapshot in memory during repair.

### Observing cache state

- `query` (default JSON): `stats.index_cache_hit`.
- `impact --format text` and `neighbors --format text`: leading
  `Index: cache-hit`/`cache-miss` line.
- `query --format agent` and `neighbors --format agent`: normally the same
  `Index:` header. Under a tight byte budget it compacts to `I:hit`/`I:miss`;
  an extremely small budget can omit the telemetry.
- JSON output from `query`, `impact`, and `neighbors` includes cache fields.
- `query --format text` and `explain`: no cache state is reported.
- `def`: JSON field only.
- `edges`, `symbols` and NDJSON `snapshot` with `--progress` report
  `phase=cache-hit source=index` or `phase=cache-hit source=records`
  on stderr. The record stream on stdout is unchanged.

### Size, staging files and pruning

`entire graph doctor` reports the cache root it would use (`--cache-dir`
selects another, resolved like the repository commands' cache), whether it
exists, its total bytes and files, the staging files in it, and bytes per
family (`cache` in `--json`). It only reads, follows no link, and stops after
one million files with `truncated` set.

A writer fills a `.<prefix>-<hex>.json.gz` staging file and renames it into
place. A killed process can leave the file behind. Cache writes check for
abandoned files older than 24 hours when they refresh the version directory's
`last-used.marker`, at most once per hour across processes. The sweep covers
the `search`, `records`, `extraction` and `stats` families. An explicit
`index` checks on every run. A live owner protects its staging file even
when writing pauses for longer than 24 hours. Reuse of a process ID can
delay cleanup. For older names without a process ID, a writer in a
different job can still hold the file open. Both automatic and manual
cleanup defer removal when the file is in use or the operating system
cannot establish that it is idle. On macOS the kernel refuses to unlink
busy older files. A dry run uses a separate open-file check and skips
these older names when built without that check.

`entire graph cache prune` removes key-addressed artifacts no write has touched
for `--older-than` (`<n>h`, `<n>d` or `<n>w`, default `30d`), staging files
older than the smaller of that age and 24 hours, derived directories left
empty, and older idle version directories under the automatic rules above.
Reads do not refresh an entry's age, so an entry still in use can be removed;
the next command that needs it rebuilds it. A version directory with a lock
another process holds is skipped. `--dry-run` reports without removing;
`--format json` prints the counts.

During `index`, staging cleanup, legacy snapshot identification and
local worktree reclamation share a limit of 256 candidate checks and
50 ms of cleanup work. Staging can use up to 128 checks and 40 ms.
The other checks share the remainder.
The scan reads names in batches, skips unrelated names such as permanent
locks, and saves its position when it reaches the limit. It checks the
deadline between operations. A single filesystem call can run past it.
On hosted publication, one [legacy snapshot read](store-contract.md) can
also finish past the deadline so the next pass can use its saved identity.
Local cleanup reads only the header and tree of an older snapshot.
A warm hit checks retired consumers without waiting for a busy publisher.
For long lists of consumers, each pass can drop redundant claims from
verified retired checkouts under the entry lock. The remaining claims
protect the snapshot until cleanup can verify them. The recency sort
on publication is separate.

The `reclaimable_files` count reports artifacts of retired local worktrees
and abandoned staging files over 24 hours old. Manual removal still uses
the age threshold. The [retention window](store-contract.md) protects live
HEAD trees across policy variants. Asking for an evicted tree requires a
new index.

Both the sweep and `prune` stay beneath the cache root, open every directory
with the redirect checks above, never follow a link, and touch only the
families, version directories and file names Entire Graph generates, so a cache root that also
holds other files loses none of them. A cache inside a checkout whose Git
metadata the provider refuses is not swept, and `prune` refuses it.

## Updating and troubleshooting

`entire plugin upgrade graph` installs the current indexed release;
`entire graph version` confirms what is active. After an upgrade, the first
query per repository is cold because cache entries embed the provider version.
Old entries simply stop matching and can be deleted at leisure.

Working-tree queries rebuild when verification fails. If `--head` also rebuilds when you
expect a hit, check in order: a changed committed tree or `.graphignore`, a
profile or ignore/include policy mismatch, and a different cache root. For
`explain`, also check that `--cache-dir` or `ENTIRE_PLUGIN_DATA_DIR` is set.

## Reports and the status line

`entire graph stats --repo .` leads with **observed follow-up** from local session
transcripts: the next five calls after a locate result arrived classify it as a
re-query, a read of a named file, no follow-up, censored, an error, or ineligible.
Only result rows name located files; coverage, VERIFY and quoted source do not.
A read shared by multiple results is a follow-up for all of them, with its span
attributed to one result. All classes reconcile to the observed-result denominator.
An absent follow-up is not proof of an avoided call.

### Transcript discovery

Stats reads Claude Code's project directory and checks rollout headers under
`$CODEX_HOME/sessions/` (default `~/.codex/sessions/`). It includes Codex sessions
whose recorded working directory is the requested checkout or an existing
subdirectory within it. Automatic discovery skips links, nested checkouts and
files without a recognizable header or absolute working directory. Use
`--sessions-dir <path>` to scan a directory tree explicitly, including other
checkouts, or `--transcript <path>` for a single rollout. Codex subagents have
separate session IDs. A Claude transcript still includes its subagent files.

Stats also reads Cursor JSONL under the checkout's
`~/.cursor/projects/<path-slug>/agent-transcripts/` directory. It tries the
checkout's spelling first, then a spelling with punctuation replaced by
hyphens. If neither directory exists, it tries the resolved checkout path.
Only the first matching directory is used. When automatic discovery finds
no matching directory, `--verbose` says so and JSON includes
`cursor_sessions_dir_missing: true`. Each file is a separate session.
The reader recognizes structured tool uses and results in
role messages, plus `tool_call` streams with `started` and `completed` events.
Matching call IDs keep a repeated start or completion from counting twice.
Only structured commands and tool inputs count. A message that just quotes a
command contributes no call. Transcripts without usage data contribute no
reported tokens.

Use `--verbose` for counts by host or read `by_host` in the JSON report.
Each entry reports `sessions`, `graph_calls`, `exploration_calls`,
`graph_returned_bytes`, `exploration_returned_bytes` and `session_tokens`
after applying the same time window and session grouping as the totals.
An empty report has an empty `by_host` object.

Automatic Codex discovery opens headers of files modified within the
`--since` window. When one of them matches, it also opens the headers of older
rollouts and reads those of a matching session, for the usage baseline and the
original calls of a replay; records before the cutoff do not count. The shared
reader needs a complete
rollout in memory, so directory reports skip Codex files larger than 256 MiB
and show their count in text and `oversized_codex_transcripts_skipped`.
An explicit `--transcript` over this limit returns an error. This size limit
applies only to Codex rollouts.

The shared Entire CLI transcript reader supplies Codex calls, deliveries and
usage. Cached input is separate from uncached input. Output already includes
reasoning tokens. When one rollout is a prefix of another for the same session,
stats prefers the longer timeline so that a later completion or read survives.
For overlapping copies, stats takes the highest cumulative value of each usage
counter for the session. With `--since`, it subtracts the highest known values
before the cutoff once, even if only one copy contains the earlier snapshots.
Calls belong to the window in which they were issued.

### Command and output attribution

Stats inspects literal shell commands, including direct `exec_command` calls and
literal commands in JavaScript wrappers. It never executes transcript text.
It does not model what the shell does. Attribution is an allow-list of shapes,
decided from the parsed command: a graph lookup or exploration command is
counted, and its output priced, only when it is a simple command of literal
words and simple variables such as `$X` or `${X}`, with its own environment
assignments and redirects, optionally piped into `head` or `tail` with a count
or `grep` with options that only select lines and one pattern. It must be
reached at the top level of the script through nothing but statements
separated by `;` or newlines and `&&` or `||` lists. Every other member of such a list must be one
of `cd` with one unquoted literal target, `pushd`, `popd`, `echo` or `printf`
with a redirect and no `printf` option, `true` or `:`, and the members before
the command must be joined by `&&`. Every statement before it must be one of
those, `export NAME=literal` for a name other than `CDPATH` or `GREP_OPTIONS`, or itself a
counted command in an allowed shape.

Everything else leaves the command unconfirmed, without a list of its own.
That includes:

- a function definition, a branch, loop, `case`, group or subshell, `set`,
  `trap`, `exec`, `eval`, `source` or `.`, `exit`, `return`, `alias`, `shopt`
  or a coprocess anywhere in the script;
- a background job, negation, command or process substitution around the
  command;
- any other command before it, and a script that does not parse, including
  a stray `;;` or a reserved word such as `fi` or `}` out of place, or that
  holds a carriage return or another control character;
- an expansion other than a literal or a simple variable, such as `${X:?}`, an
  ANSI-C string or an unquoted backslash, and a command that spans lines;
- a quote in the words that select a graph lookup, an unquoted brace in a
  graph lookup's words, and an unquoted glob character or a leading `=` in
  them, which can stop zsh before it runs;
- a word after a redirect, a variable, brace, glob or leading `=` in a redirect
  target,
  a duplicate of a descriptor other than 1 or 2 or a closed one, an input
  duplicate, an input redirect of a descriptor other than 0, a here-string, a command joined inside or words after a here-document start,
  and an expansion in the body of a here-document with an unquoted delimiter;
- a glob or brace word in a filter or a `cd` target, an assignment on a
  filter, and a pipe into any other filter;
- a wrapper such as `time`, `timeout`, `env`, `sudo` or `xargs` in front of the
  command, a quoted command name, a relative path, or a path ending in `/` or
  with `..`, a quote or an expansion in it; a literal absolute path such as
  `/usr/bin/rg` names the command by its last component;
- a nested shell started with options other than `-c` or `-lc`, or whose
  script the outer shell expands;
- in a JavaScript wrapper, any top-level statement other than a comment, an
  expression or a `const`, `let` or `var` declaration of new plain names,
  such as a function or class declaration, a pattern, a repeated name, a
  declaration without a value or of a name the wrapper calls through such as
  `tools` or `text`, a `throw`, a `return` or a branch; and a call that ends
  after a top-level initialiser other than a literal (a string, number,
  boolean, `null`, a template without substitutions, or an array or object of
  such values), or after code in a top-level expression other than a direct
  call of `exec_command`, `text`, `notify` or `Promise.all` of one array,
  under `await` or parentheses at most, with literals, such calls or their
  `.output` as arguments and a literal `cmd` for each command, such as an
  assignment, another call or a computed option of the call itself.

So `die() { exit 1; }; entire graph query` and `set -e; entire graph query`
count no call, while `cd sub && entire graph query` and
`entire graph query --query Q | head` do. When no command of a batch is
confirmed, stats records an `unconfirmed_batches` entry and adds the output to
`unattributed_returned_bytes` without counting the possible call.
A command given as an argument list rather than a string is read as one simple
command of those literal words, under the same rule; a list that starts a shell
with `-c` or `-lc` is read as that shell's script.

Redirects are read from the parsed command, so a here-document body is data
and never read as commands. A command whose standard output goes to a file is
counted, also through `>&2` when standard error goes to a file, but the
delivered output is unattributed because none of it is that command's result. If any other command could print, including `echo`,
`printf`, `pushd`, `popd` or a `cd` that is not neutral, the delivered output
is unattributed too.
A batch occupies one follow-up slot. The window starts after the final
delivery, excluding already-issued calls, waits and polls. When a Codex item
has only a completion record, its first observable call is at completion.

A literal `cd sub; entire graph query --repo .` prices files under `sub`, as
does a literal `workdir` on a wrapped `exec_command`. A dynamic directory such
as `cd "$TARGET"` leaves later lookups unconfirmed. A literal `cd` joined by
`&&` moves the later members of its list, so `cd sub && entire graph query`
prices files under `sub`. After the list, and after `pushd` or `popd`, the
root of later lookups is unknown, as does a variable in a lookup's words or `~` in `--repo`, so their results contribute
no gross covered bytes.
`pushd` and `popd` print the directory stack, so their batch output is
unattributed.

Complete attributable results include all their delivered chunks. When Codex
splits output across `input_text` blocks in `exec` and `wait`, stats joins the
text in delivery order without adding separators. A file path split across
blocks can still match a later read.

For Codex, JSON reports `incomplete_calls` and `partial_returned_bytes` for
commands awaiting completion. If a cumulative command snapshot does not extend an
earlier one, the call stays incomplete. `conflicting_snapshots` counts these
calls, and only the known partial bytes count. `orphan_results` counts deliveries
without a matching call. Their bytes are unattributed. A matching copy of
the same delivery in another transcript of that session resolves the orphan.
For combined output with unclear boundaries, `ambiguous_calls` counts affected
commands and `unattributed_returned_bytes` counts the output once. This includes
shell substitutions, a heredoc mixed with a lookup and wrappers that print
additional text. Only complete, attributable results contribute to follow-up
rates and the model. Text reports flag these gaps too. Stats runs in the Go host with either engine selected.

### Interpreting the model

The signed modeled balance assumes each no-follow-up result replaced one average
exploration result of its session, subtracts all locate-result bytes and converts
bytes/4 to estimated tokens. It retains losses and states its credited population.
Task quality, query equivalence and output truncation are not controlled, so this
cannot establish causal or billed-token savings.

The comparison is `unavailable` unless a session has both result types; an
available zero can also be cancellation between positive and negative sessions.
`--verbose` includes observed usage, transcript-reported tokens, comparison
population and assumptions, plus the legacy unvalidated 1:1 context model.
`--format json` remains additive and independent of `--verbose`. The default stats
headline and the status line use the observed follow-up and `modeled_balance_*`
fields. Legacy positive-only savings, percentage
and graph-first fields are retained for compatibility, not endorsed as evidence.

`--since` prunes transcripts by file mtime before parsing them, and unchanged
transcripts are memoised under the cache directory keyed on file identity plus
the binary's own identity, so repeat runs do not re-parse gigabytes of session
log. `--no-cache` forces a full re-parse; `--cache-dir` relocates the memo.

`entire graph statusline` renders the single-session variant as a Claude Code
status line: gross covered tokens (`gross_covered_est_tokens`) once the session
has made a graph lookup, and the signed modeled balance
(`modeled_balance_est_tokens`) when stats has a comparison, in estimated tokens
only. When HEAD is indexed it shows the graph's size as `N nodes | M edges`,
the `counts.symbols` and `counts.relations` that `entire graph index` last
reported for HEAD's entry (full before fast), read from the `<key>.counts.json`
file beside it; nodes are symbol nodes only, not file or external-endpoint
nodes. When HEAD has no index it says how many commits behind the nearest indexed
first-parent ancestor is (at most 5), else `not indexed`, and shows no size. The line shows no
index state when there is no commit yet, when git cannot be run on the checkout (metadata
validation or the HEAD read fails), or when the index state cannot be read. It is opt-in:
`entire graph setup` asks at a terminal, or installs it with `--statusline`, in
`.claude/settings.local.json`; see [agent activation](agents.md).
`scripts/entire-graph-statusline.sh` remains only as a shim that runs the
subcommand, for settings that still name it. It prefers `entire graph statusline`,
which reads the cache `entire graph index` writes; `ENTIRE_GRAPH_BIN` or an
`entire-graph` on PATH runs only when `entire` is not on PATH.

## Release archives

```sh
scripts/release.sh
```

The release script writes `dist/release-<version>/` with one archive per target
and a `checksums.txt` manifest. Non-Windows targets use `.tar.gz`; Windows
targets use `.zip`. `VERSION=<value>` overrides the version; otherwise the
script uses `git describe --tags --always --dirty`.

Each archive carries `entire-graph`, `standalone-graph`, `README.md`,
`LICENSE`, `NOTICES`, `NOTICES-RUST` and `entire-plugin.yml`. The binaries
have an `.exe` suffix on Windows. For single-file plugin installations,
the release CLI carries a Zstandard-compressed copy of the matching
companion. It verifies the uncompressed size and SHA-256 digest before
installing it locally. A matching sibling works without extraction.
See the [engine guide](rust-engine.md). Run `scripts/gen-notices.sh --check` to
verify attribution for the grammars and Go dependencies. The release build
generates `NOTICES-RUST` from the locked Cargo dependency licenses.

Build on the target host. If set, `ENTIRE_RELEASE_TARGET` must name that
single native `GOOS/GOARCH` pair. Release targets are Linux and macOS on
amd64 and arm64, and Windows on amd64. Windows arm64 no longer has an
archive because it lacks a supported Rust companion.

The script writes checksums and signs archives when configured with
one of the following keys.

- `COSIGN_KEY=<key-ref>` with `cosign` on `PATH` writes `<archive>.sig`.
- `GPG_SIGNING_KEY=<key-id>` with `gpg` on `PATH` writes `<archive>.asc`.

If both signing variables are set and both tools are available, cosign takes
precedence and the script writes only the `.sig` file.

The script does not publish artifacts. On non-draft pull requests that touch
[release inputs](../.github/workflows/release.yml), the `release` workflow
builds and verifies both Linux archives, including fresh-runner smoke tests
and distribution checks. Native macOS and Windows tests still run in `test`.

Pushes to `main`, pushes of `v*` tags and manual runs verify all five archives.
Only tag runs publish the release and `checksums.txt`. This includes manual
dispatches on a tag, as used by the nightly workflow.

Release notes come from the tag's `CHANGELOG.md` section when one exists, and
fall back to auto-generated commit notes otherwise, which is the path nightly
prereleases take. Before tagging, run `mise run changelog:release <version>`
in the release pull request: it moves the fragments under `changelog.d/` into
a new `CHANGELOG.md` section and deletes them (see
[`changelog.d/README.md`](../changelog.d/README.md)).

Linux archives need glibc 2.28 or later on amd64 and arm64. That covers
RHEL 8 and 9 and their rebuilds, Debian 12 and Ubuntu 22.04. The workflow
builds them in a Rocky Linux 8 container. `scripts/release-glibc.sh`
fails the build when either binary has a strong reference to a newer glibc
symbol. Optional newer symbols, which load only when present, are allowed.

The workflow checks every archive before it publishes. A fresh runner per
platform, without the build toolchain, unpacks the archive and runs
`scripts/release-smoke.sh`. That script answers one query through the
companion, both as unpacked and as a host-only installation. It also requires
a query to fail when the companion cannot load. `scripts/release-distro-smoke.sh`
repeats the check for each Linux archive in Rocky Linux 8 and 9,
Debian 12 and Ubuntu 22.04 containers. Run either script locally on a
downloaded archive. The container check needs Docker.

The publish job attests build provenance for each archive with GitHub
artifact attestations, and verifies the attestations before upload.
Every action in the release workflow is pinned to a commit SHA, and its
build container to an image digest. `scripts/check-action-pins.py` parses the
workflow as YAML and fails it on any `uses:` that is not a commit SHA with a
version comment, and on any `docker://`, container or service image without
an `@sha256:` digest. Check a
download with the GitHub CLI:

```sh
gh attestation verify entire-graph_<version>_linux_amd64.tar.gz --repo entireio/entire-graph
```

## Family engine selection

Run `entire graph health --repo .` to see the families grouped by engine.
In `health --json`, `family_engines` maps every registered family to its
effective route, including families absent from this checkout. The report
also applies when health reuses an index.

With `ENTIRE_GRAPH_NEXT` unset or blank, all families currently use the old
Rust engine. To force that route even as defaults change, run
`ENTIRE_GRAPH_NEXT=off entire graph health --repo .` or export
`ENTIRE_GRAPH_NEXT=off` for the rest of the shell session. Unset the
variable to restore the defaults.

A comma-separated list replaces the defaults. For example,
`ENTIRE_GRAPH_NEXT=shell,zig` selects only Shell and Zig for the new core.
Use `all` to select every family. A mixed request shares one graph.
The `next` families use the new binding policy and the `old` families
use compatibility binding. Explicit indexes are separate for each selection.
The separate `ENTIRE_GRAPH_ENGINE=go` rollback reports `go` for all families
and rejects explicit requests to use the new Rust core.

## Graph health

`entire graph health` always reports indexing health, including `ok`. The default
is text; `--json` (or `--format json`) returns structured data. It uses committed
`HEAD` with the `full` profile. `--profile`, `--cache-dir`, `--ignore-file` and
`--include-file` select the same cache variants as `index`. A missing index is
built locally, with a build notice on stderr. `--refresh` rebuilds and invalidates
derived query entries even when the source tree is unchanged. No source files or
ignore rules are modified. `doctor` keeps its existing capability-check behavior.

Health is shared by indexes, snapshot summaries and query summaries in
`completeness.health` (additive schema 1.3). It includes `source_files`,
`flagged_files`, `flagged_percentage`, `threshold_percentage`,
`intentional_skipped_files`, `status`, and a per-language breakdown. Existing
`stats.completeness_level` (index/health: `counts.completeness_level`) agrees with
that status. Existing fields and full diagnostic arrays remain available.
Below `ok`, `health` gives the reason (`Reason:` in text, `health_reason` in
JSON), such as "only 1 of 3 recorded files were parsed", and `index --strict`
adds it to its error. It is derived from the stored counts when the report is
rendered, so a cached index has one too.

The percentage is `100 × unique flagged source files / eligible source files`.
The inclusive degradation threshold is 5%; status comparisons use integer counts
without rounding. A file with several diagnostic categories or failures in both
parser phases contributes once. `E_MINIFIED`, `E_FILE_TOO_LARGE` and `E_TEMPLATE` are intentional
skips, excluded from the numerator and reported separately. Eligible skipped
files remain in the denominator. Unsupported recognized source and source read
failures count even when no file record could be emitted.
An optional diagnostic `language` preserves shebang-based classification when
an extensionless source file cannot be read in full.

Eligibility is defined centrally in `internal/sem/health.go`: recognized
programming, template, stylesheet and interface languages count, including
inventory-only languages and scripts identified by shebang. Documentation,
configuration and data formats do not count: for example Markdown, JSON, YAML,
XML, TOML, INI, HCL/Terraform, CUE, Dockerfile, Make and project manifests.
Unknown file types are not assumed to be source. Source files under documentation
directories still count. Files excluded by ignore/build policy are outside the
snapshot scope. Query-selected snapshots calculate the same metric over their
selected scope, not an unexamined whole repository; a no-hit search may reuse a
complete cached report, or omit health when no graph was built.

With zero eligible source files, the percentage is explicitly 0 and the threshold
alone yields `ok`. Stronger guards remain, in their existing order: a majority
unparsed yields `unsafe`; a parsed graph with zero symbols yields `degraded`;
otherwise more than 25% flagged yields `unsafe`, and more than 25% unparsed yields
`degraded`. The existing recorded-file
guards also apply, including to zero-source scopes. A truly empty scope is `ok`.
The report's threshold is therefore not the sole reason a status can be degraded.

Meaningful diagnostics are retained below 5%, and relevant query warnings still
appear. Diagnostics describe parser limitations and incomplete extraction; they
do not establish that source code is invalid. The health command lists affected
files, effects, and locations in diagnostic `detail` when the parser supplies
them (timeouts and read failures may have no line/column). Its JSON additionally
contains `diagnostic_categories` and `intentional_skips`, without removing the
original `partial_failures` or `warnings` arrays. Language percentages cover
eligible source; categories and diagnostic lists also retain non-source failures.

`health` and `index` also report `skipped_paths`: every committed path the graph
leaves out, with `total`, counts in `by_reason`, and a `paths` list of `path`,
`reason` and `detail`. The reasons are `submodule`, `symlink`,
`nested_repository` (an untracked clone inside the checkout),
`builtin_directory_rule` (`vendor`, `node_modules`, `third_party` and the other
built-in dependency directories), `unrecognized_extension` (also a shared
suffix such as `.cl` whose content is not the registered language), `size`,
`minified` and `template` (a YAML template, such as a Helm chart template, that
is not YAML until rendered). Each path is counted once. Apart from size, minified
and template skips, which
keep a file record, and paths the ignore rules exclude (credential stores among
them, which are never named), every committed tree entry is either a file
record or a skipped path. `paths` holds at most 1000 entries, with
`paths_truncated` set when there are more; `total` and `by_reason` still count
every path. Health text names the first 50. A committed symlink to a regular
file inside the repository is still reported, and with the Rust engine imports
through it resolve to that file. A failure to list the report is a
`W_SKIP_REPORT_UNAVAILABLE` warning rather than a failed command.

When the listing identifies an empty file with an unrecognised name,
indexing and skip reporting can rule out a script without opening the
file or requesting its Git blob. The path still counts towards the file
limit and the skip totals. Recognised empty sources keep their file records
and unsupported source extensions keep their diagnostics. A nonempty file
with an unfamiliar suffix can still be a script, so Graph checks its
interpreter line even when the executable bit is clear.

The built-in directory rule yields to a rule that names the directory with a
literal name: an `--include-file` rule such as `vendor/`, or a directory
negation such as `!vendor/` in `--ignore-file`, `.graphignore` or a committed
`.gitignore`. File globs (`*.go`) and wildcard-led rules (`!*/`) do not bring
a dependency tree back. In an include file `!` excludes, so `!vendor/` there
keeps the directory out.

When `def`, `neighbors`, `impact` or a one-word `query` finds nothing, it names
up to five files at committed HEAD that contain the name as a whole word but
whose definitions the lookup could not see, since it may be defined there:
files skipped by the built-in directory rule or for an unrecognised extension,
files too large (`size`) or minified, files whose parse failed
(`partial_failure`, with the diagnostic code), and files the repository's own
ignore rules excluded (`repo_ignored`, with the rule). Rules passed with
`--ignore-file` are not the repository's, and their files are never named.
When more files match, the text says how many and `skipped_mentions_total`
counts them. `def`, `neighbors` and `impact` JSON carry the list as
`skipped_mentions`; `query` gives the hint in text and agent output only.

`cache_freshness` is `matching_index`, `built`, or `rebuilt`; `index_cache_hit`,
`commit`, `tree`, `profile` and `index_latency_ms` provide the underlying evidence.
Freshness means a matching committed tree, provider, profile and indexing policy,
not the absence of uncommitted source changes. The schema and both cache-family
versions invalidate earlier status calculations, including local `dev` builds.
Symbol IDs are unchanged. Caches use the platform per-user directory unless
`--cache-dir` or `ENTIRE_PLUGIN_DATA_DIR` overrides it.

### Downstream compatibility check

Run `mise exec -- python3 scripts/test-brain-health.py /path/to/entire-brain`
against the Brain version intended for deployment. It builds this Graph checkout,
generates four synthetic snapshots, and uses a Go test overlay to exercise Brain's
actual stream reader without editing the consumer checkout. The check covers
schema acceptance, summary merging, retained health metadata and diagnostic
code/detail, re-serialized snapshots, and completeness-to-trust mapping.
It is a reader compatibility check, not a full SQLite indexing or deployment test.

Schema 1.3 advertises the optional fields; it does not negotiate completeness
policy. Brain maps provider `ok`/`degraded`/`unsafe` to `trusted`/`partial`/`low`,
so the requested 5% boundary changes those trust labels. This is intentional.
Brain versions that only declare an older supported minor accept 1.3 with a
newer-minor warning; do not suppress that warning without consumer-side evidence.
Brain also has a separately computed completeness/freshness axis: its legacy
10% parse-error rule is not changed by this Graph release. Consumers requiring
the same policy on that axis need a separate coordinated update.

### Selective views derived from a complete cache

A derived view retains the selected files and symbols, and filters the complete
graph's resolved relations to selected endpoints (or external targets). It does
not repeat name resolution against only the selection. An uncached selection
may guess a same-named target or externalize an edge whose real target is not
selected; the filtered view can omit those edges. Consequently, whole-snapshot
parity with an uncached selection is not the contract. The tests bound dropped
edge classes and check exact ranking on fixture queries, without proving
universal ranking equality. This semantic choice accompanies the cache-sharing
change and is part of its manual review.

## Invocation logging

Run `entire graph configure --log=true` once to record subsequent Graph calls
across repositories for your OS user. This includes terminal commands and
agent calls. Use `entire graph configure --log=false` to stop. Both commands
write the boolean `graph.log` in Entire's user settings file, normally
`~/.config/entire/settings.json`. Other settings are preserved. Repository
settings cannot turn logging on. The default is off. For a single process,
`ENTIRE_GRAPH_LOG=1` or `0` takes precedence. Check `entire graph doctor`
for the effective value, source and directory.

Treat logs as private source material. They can include credentials, prompts,
paths, build logs and code. There is no automatic upload, deletion or size cap.
Manage retention separately from cache pruning.

Files live under `$ENTIRE_PLUGIN_DATA_DIR/log/YYYY-MM-DD/HH.otlp.jsonl` in UTC.
When invoked directly without a plugin data directory, Graph uses
`$ENTIRE_PLUGIN_DIR/data/graph` or Entire's default plugin data location.
That defaults to `~/.local/share/entire/plugins/data/graph` on Unix
(under `$XDG_DATA_HOME` when set) and `%LOCALAPPDATA%\entire\plugins\data\graph`
on Windows (under `%USERPROFILE%\AppData\Local` when unset).
Windows stores a private random value in `.graph-writer-key` under the plugin
data directory to derive named pipe addresses. Keep the directory private.
First use requires a filesystem that supports hard links, such as NTFS.

A restarted writer uses a fresh `HH-<id>.otlp.jsonl` segment if that hour
exists. Older plain `.jsonl` segments are left untouched. Select only
`*.otlp.jsonl` when importing into an OTLP Logs reader.

Each line is a self-contained OTLP JSON `ExportLogsServiceRequest` with one
record at `resourceLogs[0].scopeLogs[0].logRecords[0]`. The service name is
`entire-graph` and the scope is `entire.graph.invocation`. Graph writes these
files locally without contacting a collector. To list event names and IDs
without displaying request or response bodies, run

```sh
jq -r '.resourceLogs[].scopeLogs[].logRecords[] |
  [.eventName, (.attributes[] | select(.key=="invocation_id").value.stringValue)] |
  @tsv' path/to/HH.otlp.jsonl
```

A call can span files. Group by the `invocation_id` attribute and order by
`seq` numerically from zero. OTLP encodes integer attributes as decimal
strings in `intValue`. A disconnected client retries once with the same ID
and sequence. Deduplicate by that pair if the acknowledgment was lost.

- `graph.request` includes `argv` and available agent identifiers. For
  non-UTF-8 arguments, `argv_base64` contains a parallel array of the
  original arguments as OTLP byte values. When a repository path or session
  identifier contains invalid UTF-8, its attribute uses `bytesValue` instead
  of `stringValue` to preserve the original bytes.
- `graph.input` records input consumed from query, context and explain files
  or stdin, as well as hook and status line payloads.
- `graph.stdout` and `graph.stderr` record what Graph attempted to deliver
  before terminal or pipe writes. For each input or output stream, concatenate
  the UTF-8 bytes of `body.stringValue` or the base64-decoded bytes of
  `body.bytesValue` in sequence.
- `graph.complete` carries `exit_code` and `duration_ns`. A missing completion
  means the invocation is in progress or interrupted.

A local helper starts on demand and exits after five idle minutes. It
acknowledges each write before the command proceeds. Graph warns and ignores
an invalid environment override, keeping the user setting. If the settings
file is unreadable or malformed, Graph warns on stderr and continues with
logging off. Doctor reports `logging_source=invalid`. With logging enabled,
a failed write stops delivery of unrecorded output. A failed completion write
is reported on stderr and changes a successful exit to 1 while preserving an
existing nonzero status. If storage is unavailable, use
`ENTIRE_GRAPH_LOG=0 entire graph configure --log=false` to turn logging off.
A process kill can leave an incomplete last line. Writes do not wait for
physical disk synchronization and do not protect against power loss.
