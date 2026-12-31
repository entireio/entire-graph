# Merge-base comparison on the fixture corpus

The corpus goldens compare a change with the goldens the same change carries,
so a change that regenerates them with `-update` passes whatever it removed.
This comparison checks the other direction mechanically: every symbol and
relation that the change's merge base records on the fixture corpus must still
be recorded at the head, unless the change says it means to remove it.

Push early and open a draft. The `merge-base compare` workflow
(`.github/workflows/merge-base-compare.yml`) runs when you open or reopen
a pull request or push a new head, whether the pull request is a draft or
ready for review. Changing draft status alone leaves the run in place.
Check the final `merge-base compare` job summary for removals.
Before marking a parser or resolver change ready for review, wait for that
job to pass on the current head. Run locally only to reproduce a CI failure.

    mise run compare:merge-base            # against origin/main
    mise run compare:merge-base -- --base-ref upstream/main --summary /tmp/summary.md

## Ordered family replay

From the repository root, build the host and companion together, then run

    go run ./tools/mergebasecompare families
    go run ./tools/mergebasecompare families --next swift --jobs 2 cases/swift

This local mode runs the same binaries on each fixture with the route off
and with the selected families enabled (default `all`). It bypasses caches.
It compares every byte of the two public NDJSON streams in each profile,
including the header, summary, duplicates and row order. It reports the
first differing row in each stream. The corpus's invalid ignore files
produce one refusal record each, including the exit status and message.
A difference exits 1. Incomplete output, a companion failure or a host
that ignores the switch exits 2. No merge base or removal lists are used.

## Pull request family parity

Every ready pull request runs the fixture corpus, provider fixtures and language
matrix through the CLI in isolated test workers. To repeat the job after building the companion,
run the following from the repository root on Linux or macOS.

    export ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph"
    go test -v -count=1 -timeout 3h -run '^TestFamilyParity$' ./tools/mergebasecompare \
        -args -family-parity=/tmp/families.json -family-jobs=6

For a focused run append `-family-fixtures=cases/swift,cases/ets`. A complete run
requires every registered family. Each worker compares the production snapshot
with `all` and then each family named by the production file records. A mixed
fixture counts in every selected family's total. Use the `all` total to count
the corpus once. All streams include failures, headers, duplicates and summaries
in their original byte order. A whole-input refusal has no records or cache to
replay and is counted separately.

Each profile starts uncached. The test then builds an explicit index for each
route, requires a replay from that index and compares it with the fresh
snapshot. It repeats all three profiles on a one-file edit with the previous
indexes available. The report identifies the edited path for each replay.
An empty inventory without a tracked file has no edit. The persisted replay is
needed to catch cache-only drift that the uncached family command cannot see.
Workers use the Go test harness's private read-only copy of the Rust companion
to amortize hashing. At most six workers run, one at a time per named family.

## What it does

1. Computes the merge base of the head and the base branch, and builds both
   commits (the `entire-graph` host and its `standalone-graph` companion). CI
   takes the merge base from the pull request's own commits and builds it in
   the run; no baseline build or record set comes from anywhere else. The
   local task [caches completed merge-base builds](#local-build-cache) by
   verified inputs. The fixtures go to a scratch directory in the system
   temporary directory. The comparison runs on Linux and macOS and refuses,
   with one message before any fixture is written, on Windows or when that
   directory lies inside a Git repository (set `TMPDIR` or pass `--work`
   outside it).
2. Replays the fixture corpus through both builds in the `syntax-only`,
   `fast` and `full` profiles, each build through its own
   `entire-graph snapshot --format ndjson`. The corpus is every fixture under
   `internal/corpus/testdata` and every directory under
   `internal/sem/testdata/fixtures`. **Both builds read the head's fixtures,
   plus the merge base's copy of any fixture the head deleted, in CI and
   locally alike** (locally the head is the working tree): the comparison is
   of two builds on one input, and fixtures the base branch added or changed
   after the merge base are not read. In CI only the comparison tool and
   `ci-inputs.sh`, which checks out each commit's corpus and reads its
   intended-removals lists, come from the commit the workflow runs on (the
   pull request merged into its base), so a head that predates the tool is
   compared too. A fixture is read from a plain directory, or committed to a new
   repository when its committed tree differs from the plain directory
   (`corpus.PlainEligible`), as the corpus test does.
3. Compares the file, external-endpoint, symbol and relation records of each
   fixture and profile by key: a symbol by its id, a relation by its type and
   its two endpoints, a file by its path. A key only the merge base has is
   *removed*, one only the head has is *added*, and one whose fields differ is
   *changed*. Where one key holds several records, the differing ones are
   paired as changed and the unpaired ones on either side are removed or
   added. The diagnostics of the closing summary (or of the header, when a
   stream has no summary) are compared too: each partial failure by code and
   file, each warning by code, and each language's tier. The rest of the
   header (build metadata such as the identity revision and provider
   version) and the summary's totals are not compared, and identity-revision
   fields are dropped from every record, so a revision bump alone reports
   nothing. A build that refuses a fixture records the refusal in place of
   its records.
4. Fails when a symbol or relation is removed and the change does not list it
   as intended. Other differences, diagnostics included, are reported, not
   judged: whether an added edge is correct is for review.

The summary (the job summary in CI, standard output locally) counts the
records added, removed and changed by language and record type (the relation
type for relations), lists every blocking removal, every removal accepted with
its reason, and the other differences, each difference in one list only.

The comparison runs on Linux and macOS. On Windows the local task stops
before fetching or building either tree and prints one message explaining
that some fixture file names cannot be created. The system temporary
directory must also be outside every Git repository. The comparison tool
checks this after both builds and before writing any fixture.

## Local build cache

The merge base, the working tree and ordinary Rust builds use separate Cargo
target and intermediate directories, even when the shell or Cargo configuration
sets paths for them. Sharing either directory can make Cargo reuse the other
tree's code when a source file has an older timestamp.

The cache defaults to `$XDG_CACHE_HOME/entire-graph-merge-base-compare`
(usually `~/.cache/entire-graph-merge-base-compare`). Set
`ENTIRE_GRAPH_COMPARE_CACHE` or pass `--cache-dir` to choose another location.

Use a trusted, user-owned local filesystem with working advisory locks and
atomic rename. The cache contains executables and fixture data. Never restore it
from downloads, CI artifacts or other users, or share it with untrusted builds.
The driver rejects a linked or group/world-writable cache root. Its private
`v4` directory ignores previous cache layouts.

The driver extracts the merge base into a private directory on every run.
One producer per key builds the host and companion. It publishes the completed
pair with a single rename. Readers copy the pair under the same lock and verify
both digests before use. The key covers the commit, Git archive (including
sources, manifests, lockfiles, identity and build scripts), driver, tools,
platform, target, build flags, Cargo configuration and native inputs. Expect
`baseline build hit` or `baseline build miss` on stderr.

The key includes native compiler and archiver overrides in plain, `HOST_`,
`TARGET_` and target-suffixed forms. For example, changing `HOST_CFLAGS`
or `CPPFLAGS_x86_64-unknown-linux-gnu` (also spelled
`CPPFLAGS_x86_64_unknown_linux_gnu`) invalidates the baseline and snapshots.
The driver includes all forms because `cc` combines flags across levels.
It hashes resolved tool files too. For a multiword command, an unresolved
or relative tool path, or a `CROSS_COMPILE` prefix, the driver bypasses
comparison cache reuse, including candidate Cargo directories.

Both builds always run the profile probes. Only the baseline can reuse a
successful, complete fixture stream. Keys include the verified build, hashes
of both executables, fixture name, paths and bytes, plain or committed mode,
Git commit where applicable, profile, NDJSON format revision and the
collector binary digest. Changing the collector invalidates snapshots while
preserving the baseline build. A changed head fixture invalidates that
baseline input too. Refusals, errors, parse timeouts and truncated streams
are never cached. The next comparison runs those snapshots again.
The driver reports snapshot hits and misses. Candidate snapshots, scratch
repositories, provider caches and reports remain private to the run.

Each checkout keeps separate locked Cargo directories under `v4/worktrees/`.
The task always asks Cargo to build the candidate. A local source change
cleans only the local package, even for backdated edits. The task clears
the candidate's release dependencies if the toolchain changes (including
a compiler replaced at the same path) or the stamp is missing or
incomplete. Early v4 stamps lack the toolchain digest, so the first
build with one of those stamps also clears release dependencies.
The [Go build cache](https://pkg.go.dev/cmd/go#hdr-Build_and_test_caching)
remains enabled. The driver adds a digest to cgo preprocessor flags for
native dependencies including nested grammars and the resolved Tree-sitter
module. Trust the pinned dependency stores, system libraries and SDK.
For changes outside these inputs (for example an in-place SDK or custom
wrapper dependency update), change `ENTIRE_GRAPH_COMPARE_SALT` for every
worker or use a fresh cache and Go build cache.

    mise run compare:merge-base -- --sccache
    mise run compare:merge-base -- --no-cache

The first option uses an installed [sccache](https://github.com/mozilla/sccache/blob/main/docs/Rust.md)
for eligible Rust compilations, preserves an existing RUSTC_WRAPPER, and
falls back to Cargo when sccache is absent. It does not configure any service.
Use only trusted local wrapper settings. The second option bypasses the
comparison cache, including candidate Cargo directories. Ordinary compiler
caches still apply. Neither option changes benchmark or CI jobs.

After interruption, rerun normally. Process exit releases locks. Incomplete
staging directories are ignored and damaged entries rebuilt. If the location
is unsafe or a lock fails, use a new private directory or bypass the cache.
To reclaim space, stop all comparisons using that cache first, then remove
its `v4` directory (or obsolete older entries). Never unlink active locks.

Run `mise run test:merge-base-compare` for the offline driver checks. The
Go collector tests cover profile isolation, recovery and raw byte equality.

## Intended removals

A change that means to remove a record lists it in a file of its own under
[`intended-removals/`](intended-removals), named
`<trail or pull request number>-<name>.txt`, one line per record, copied from
the summary's list of removals and followed by the reason:

    corpus/case-0001 fast,full relation CALLS Python:m.py:function:a -> Python:m.py:function:b # resolved through a dynamic table, never right

The second field is a comma-separated list of profiles, or `*` for all three.
A token that contains a space, `"`, `#` or `\` is written Go-quoted, as the
summary prints it. Lines starting with `#` and blank lines are ignored. Every
`*.txt` file of the directory is read; because each change adds its own file,
two changes never edit the same one and merge without conflict. Only lines
the change adds count: lines already present at the merge base, in whichever
file, were added by earlier changes and accept nothing, so the files can be
deleted whenever they pile up. A line that matches no removal is reported as
a warning, with its file and line. A merge base from before the directory
existed holds the single list `intended-removals.txt` instead, which is read
the same way.

## Shards and run time

The corpus is about 1,800 fixtures; three profiles on two builds make about
10,800 snapshot runs, roughly 1,700 CPU-seconds. CI splits them into eight
shards by position in the sorted fixture list (`collect --shard I/8`); the
`report` step requires every shard exactly once and that together they
replayed every fixture. The merge-base companion is usually restored from
the companion cache that the test workflow fills on `main`.

## Exit status

0 nothing blocks; 1 an unlisted symbol or relation was removed; 2 the
comparison could not run (a build failed its probe, a shard is missing, the
file of intended removals does not parse).
