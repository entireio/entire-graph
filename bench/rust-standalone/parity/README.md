# Testing the standalone snapshot against Go fixtures

The production semantic suite exercises more APIs than the standalone
executable exposes. This harness reports these checks.

- **Go assertions** run the complete semantic package with an observation
  overlay. Only the test binary changes. The observer copies already-read
  bytes and records the originating top-level test when available on its
  stack. These tests run against Go. Timing-sensitive tests may be affected
  by collecting inputs.
- **Snapshot comparisons** run the real Go and Rust executables on
  the same captured inputs, reconstructed as clean, committed Git
  trees. They must produce byte-identical complete NDJSON. This tests each
  program without changing it. The replay selects one profile for every tree.
  Worktree, isolated parser and relation fixtures become committed snapshots.
  A match only establishes equality for the selected snapshot profile and
  source bytes. Cancellation, partial input and internal APIs need direct tests.
- **Direct assertions** rerun original Go tests against Rust parser
  results and typed Rust records for compatible committed fast requests.
  The overlay leaves the existing Git preflight in place. It runs the Rust executable and decodes its
  records into the original callback. The caller supplies the requested
  provider version, since the executable always emits `dev`. No Go
  snapshot runs in place of a failed Rust call. Other calls in the same
  test may still run in Go. Test passes count as direct coverage only
  when accompanied by successful Rust invocation events.

## Capture and compare

Use a fresh private scratch directory. Keep both binaries stable throughout
the run. Run from the repository root with the [build prerequisites](../README.md#reproduce).
Inspect all exit statuses, including the Go suite's if it fails.

```sh
work=$(mktemp -d)
p=bench/rust-standalone/parity
cargo build --manifest-path bench/rust-standalone/Cargo.toml --release --locked --offline
cp bench/rust-standalone/target/release/standalone-graph "$work/rust"
go build -buildvcs=false -o "$work/go" bench/rust-production/snapshot.go
go test -list '^(Test|Fuzz)' ./internal/sem > "$work/list"
python3 -B "$p/collect.py" "$work"
GRAPH_FIXTURES="$work/fixtures" go test -count=1 -timeout 120m -json \
    -overlay="$work/overlay.json" ./internal/sem > "$work/tests.jsonl"
python3 -B "$p/replay.py" "$work" --profile full --go "$work/go" --rust "$work/rust" \
    --timeout 7200 --recheck-timeouts
python3 -B "$p/coverage.py" "$work" --list "$work/list"
```

Use `--profile fast` for the earlier fast snapshot experiment. The replay
records the selected profile as `replay_profile` alongside the original
request. Switching profiles invalidates the cached streams and replaces
`replay.jsonl`, so preserve the first report before switching.

The replay above allows up to two hours per process because it runs deadline
fixtures to completion. One nested JavaScript input produces over 1 GB of
NDJSON per implementation. The outer timeout leaves the production parser's
own deadlines unchanged. A retry of a timed-out parse archives the first
outputs. Count any remaining timeout as a difference. Reproducing a passing
comparison later does not erase the earlier failure.

Use `--jobs 3` to compare up to three distinct trees concurrently.
For live comparisons add `--follow` to the replay command in a second shell
and run `touch "$work/done"` after capture exits. Do not run two replays
against the same scratch directory. The harness stores case directories by
source hash. It reuses an output only when the binary digest matches
and its header names the resolved repository path for this case. A copy
at a new location gets a fresh stream. Cases
contain a synthetic Git repository with no checkout. Inspect one with
`git -C "$work/cases/$key/repo" show HEAD:path/to/file`. Never reuse a
scratch directory if the files, Git trees or environment have changed.

## Exercise compatible test assertions

```sh
direct=$(mktemp -d)
python3 -B "$p/direct.py" "$direct"
GRAPH_RUST_BINARY="$work/rust" GRAPH_FIXTURES="$direct/events" \
    go test -count=1 -timeout 120m -json -overlay="$direct/overlay.json" \
    -run "$(cat "$work/fast-tests.txt")" ./internal/sem > "$direct/tests.jsonl"
python3 -B "$p/coverage.py" "$work" --list "$work/list" --direct "$direct"
```

The generated test filter includes all top-level tests observed requesting
committed fast snapshots. Unsupported options, missing commits and cache
hits may prevent a direct invocation. Manually widen the filter or remove
`-run` to check requests without a test name on the stack. The conditional
dispatcher requires a committed tree and excludes worktree, selective,
custom ignore/include, explicit parse limits or truncated inventories, project
version, ignored-path accounting and progress callbacks. Unserialized Go
fields are unavailable. The adapter buffers each Rust stream, so it cannot
validate Rust callback timing, incremental emission or memory.

When a caller cancels an active snapshot or reaches its deadline, the
adapter stops the child process and returns the caller's context error.
Events retain the process start flag, OS error, cancellation cause and
number of records emitted. Coverage reports a verified cancellation only
when the process started, the adapter returned that context error and the
original Go test passed. A cancellation alone contributes no successful
snapshot result. This checks cancellation at the process boundary. It does
not demonstrate cooperative cancellation inside the Rust parser.

## Reading the results

`coverage.json` includes top-level Go outcomes, captured fixture kinds,
unique replay keys, byte differences and direct invocation events. A blank
test name groups calls without a test on the current stack. Subtests and
duplicate invocations can share captures. `replay.jsonl` shows original
profile and worktree settings, counts, errors and the first differing line.
`Expected` describes the listed paths or relation inputs, while `inputs`
counts distinct successful reads. They may differ because of filtering,
supplementary reads, cancellation or oversized files.

The synthetic tree represents only source bytes, using ordinary file modes.
It never copies test Git metadata, symlinks, ignore rules outside those
bytes, permissions, history, callbacks, precomputed symbols or edits during
a read. Invalid paths are errors. Empty captures have explicit `no-source`
status. Tests outside the observation hooks remain visible as uncovered.
A zero status from the report means its observed checks passed. Always
inspect coverage separately before making a broader parity claim.

## Run original parser assertions

The optional Cargo feature exposes a test-only request for parsing one file.
The overlay routes raw parser calls from original Go tests to Rust. Go still
chooses the language, then receives the Rust entity fields, byte ranges,
local and bodyless flags and parse status. No Go parser result is used to
repair a Rust result. The ordinary executable omits this request entirely.

```sh
raw=$(mktemp -d)
cargo build --manifest-path bench/rust-standalone/Cargo.toml --release --locked --offline --features parity
cp bench/rust-standalone/target/release/standalone-graph "$raw/rust"
python3 -B "$p/direct.py" "$raw" --parser --captures "$work"
GRAPH_RUST_BINARY="$raw/rust" GRAPH_FIXTURES="$raw/events" \
    go test -count=1 -timeout 120m -json -overlay="$raw/overlay.json" \
    -run "$(cat "$raw/parser-tests.txt")" ./internal/sem > "$raw/tests.jsonl"
python3 -B "$p/coverage.py" "$work" --list "$work/list" --direct "$direct" --parser "$raw"
```

The generated filter targets tests observed invoking the parser outside a
provider snapshot. The test binary uses native C and C++ grammars for raw
parser requests. The fast snapshot uses a structural scanner for these two
languages, as Production Go does. The test protocol includes declaration
name lines, Julia similarity source and JavaScript and TypeScript parameter
names. Per-call events record exclusions for cancellable contexts, inputs
over the parse budget, invalid UTF-8 and tests that access unsupported
private metadata such as type spans. A test can exercise both engines.
The report lists passes with at least one Rust parser response separately
from passes with no recorded exclusions. Successful parses may legitimately
return zero entities. Start each direct run with a fresh events directory.

## Rerun the whole semantic package with both dispatchers

Use the feature-enabled binary built in the parser step. Both direct
dispatchers can share one overlay. The combined count deduplicates
tests that invoke both APIs.

```sh
both=$(mktemp -d)
python3 -B "$p/direct.py" "$both" --both
GRAPH_RUST_BINARY="$raw/rust" GRAPH_FIXTURES="$both/events" \
    go test -count=1 -timeout 120m -json -overlay="$both/overlay.json" \
    ./internal/sem > "$both/tests.jsonl"
python3 -B "$p/coverage.py" "$work" --list "$work/list" --both "$both"
```

All original test bodies run. Internal APIs, unsupported inputs and profiles
outside these two dispatchers still use Go. Check the per-test events
before treating any assertion as evidence about Rust.

For a targeted rerun, generate the same overlay with
`python3 -B "$p/direct.py" "$both" --both --captures "$work"`.
Add `-run "$(cat "$both/both-tests.txt")"` to the Go command. This filter
selects the union of top-level tests observed calling the parser or
requesting committed fast snapshots. The same directory also contains
`parser-tests.txt` and `fast-tests.txt` for the individual groups.
The filter is based on captured requests. Only events confirm Rust ran.

The `--list` audit checks the original Go capture log against the complete
list of top-level tests. Missing and unfinished tests are named in
`coverage.json` and make the audit fail. For concatenated logs from
resumed runs, the report preserves every package outcome. A failed
package or test still makes the audit fail after a later passing run.
Use a fresh log for a new independent result.

## Retry a parser budget failure

To investigate machine load affecting a parser deadline, add
`--recheck-timeouts` to a replay. If an existing or fresh summary contains
`E_PARSE_TIMEOUT`, the harness archives both original streams, their binary
digests and the original comparison under `cases/$key/timeout-*/`. It reruns
both executables once against the unchanged tree. Their parser deadlines
remain in force. The command still fails on any byte difference or execution
error in the new comparison. Coverage lists the previous and current outcomes,
including retries that still timed out. An equal pair that timed out on both
sides establishes agreement on diagnostics only for the affected files.
The separate `--timeout` option controls the outer subprocess wall clock.
