# Production native test sharding

The harness serves Linux, Windows and macOS through one code path.

For each target the `test` workflow compiles the configured CGO test binaries
once on a standard ephemeral runner, inventories every default-runnable root
(`Test`, `Example`, and `Fuzz`, but never `Benchmark`), and assigns each target's
share to deterministic weighted shards. The compiled binaries and immutable plan are
downloaded by independent standard runners of the same target, one per shard.

## Which tests run on each target

Each required aggregate checks its own assignments. All three must pass.
Use [the Go groups](portable_go.py) and [the original sweeps and Python
methods](linux_only.py) to look up exact IDs. Names include their package or
module and class. New tests run on every applicable host until reviewed.

To compare selections on a head, inspect the verification artifacts,
package and shard event streams, [runner](run_suites.py) discovery totals
and native Rust logs. Report counts and skips separately on the change.

### How to review a group

1. Check the root, nested cases, helpers and reached production calls.
   Inspect build tags, dispatched implementations, runtime defaults, path
   handling, word size, native libraries and process boundaries. Compare
   the per-host run and terminal events. Leave skipped, uncertain and
   host-dependent cases native. A common name or result is insufficient.
2. For equal production paths, add exact names to the appropriate group.
   Keep all table rows on Linux. Document any representatives retained
   on other hosts. Run the selection tests below.
3. An exact name check catches renames and deletions. It cannot detect
   a change in what a test exercises. When editing test data, helpers
   or production paths, check the affected callers against both lists.
   Remove the exception in the same change if a new host dependency
   appears or the classification is uncertain.
4. Keep native builds, vet, packaging, shell and companion smoke tests,
   corpus partitions, allocation probes, process supervision and live
   filesystem cases on their applicable hosts. Keep the entire mutation
   module set, shadow selection and full Linux Cargo matrix independent.

The heavy exceptions cover in-memory parsing, formatting,
search and record checks, explicit target rules and fixture contents.
The focused route table runs a child for isolation. Its input is a fixed
source string and the child computes route facts and masks. Keep the
seeded closure, unknown mask, asynchronous escape and switch fallthrough
parents on every host to exercise the same launch, environment and result
channel. Keep the child entry point native too. The interrupted-stream
test checks real exit, EOF and termination behavior on each host.

Reviewed roots in the other packages use fixed data or supplied targets.
The hook program check supplies both OS values. Settings merge
checks also need Windows because the running OS chooses the shell.
Linux exercises the common Unix settings branch. The native shell tests
still execute commands on their respective hosts.

The Python exceptions use synthetic events, target
arguments, timestamps, regular expressions and verifier mutations.
Temporary directories transport the mutated evidence. Native controls
still check complete and failed streams, absent roots, artifact layout,
hashes, modes, kernel limits, subprocesses and timeouts. Both Unix hosts
discover review helper tests. Linux runs all reviewed methods.

### Enforcement

The heavy planner and aggregate use every compiled name when checking
the exact expressions. Linux requires the reviewed roots to pass.

For non-heavy packages the first TestMain inventory invocation also
reads the internal and external test files selected by the target's
existing `go list -json ./...`. It records test and fuzz declarations and
runnable examples in `package-inventory.json`. Examples with an explicit
empty output count. Examples without expected output do not. This step
neither builds nor starts non-heavy test binaries. Each host runs one
test command. Linux runs unfiltered. Since Go applies `-skip` across
packages, an unreviewed name collision fails selection. The aggregate
reconciles the inventory with the policy, skip argument, exits and runs.
Missing, duplicate and skipped reviewed cases fail verification,
including skipped children. Ordinary native skips remain visible.

Windows runs two exact Rust tests after companion upload, using the
same GNU toolchain selected before cache lookup. macOS runs them after
Go evidence upload in the non-heavy job. Each aggregate requires the
corresponding job to pass.
`rustc --test` compiles the production Git command, Windows console helper
and filename constraints with their original tests using the standard
library alone. Each test must pass exactly once. The Git command must use
the host null device and constraints must admit the host OS and architecture
suffix. Run `python3 -B scripts/graph-core.py host-tests` from the repository
root with the release toolchain (`stable-x86_64-pc-windows-gnu` on Windows).

Run the focused checks from this directory:

```sh
python3 -B -m unittest discover -s tests -p test_testmain_inventory.py
python3 -B -m unittest discover -s tests -p test_platform_selection.py
python3 -B -m unittest discover -s tests -p test_workflow_contract.py
```

See [CI coverage](../../../docs/ci-coverage.md) for the other gates.

## Targets

`targets.py` defines the supported native targets. Each Go shard
command takes `--target` (default `windows/amd64`, so the Windows invocations
are unchanged); the workflow pins it, and it must agree with the settings file,
the host platform, `go env`, and every artifact.

| | `windows/amd64` | `darwin/arm64` | `linux/amd64` |
| --- | --- | --- | --- |
| Settings | `settings.json` | `settings.darwin-arm64.json` | `settings.linux-amd64.json` |
| Weights | `historical-weights.json` | `historical-weights.darwin-arm64.json` | `historical-weights.darwin-arm64.json` (seed) |
| Shards | 28 | 12 | 12 |
| Test binaries | `*.test.exe` | `*.test` | `*.test` |
| Command budget | 30000 UTF-16 units | 262144 argv bytes | 131072 argv bytes |
| Budget record | `commandLineUtf16Units` | `commandLineArgvBytes` | `commandLineArgvBytes` |
| Workflow jobs, artifacts | `windows-test-*` | `macos-test-*` | `linux-test-*` |
| Aggregate required check | `test (windows-latest)` | `test (macos-latest)` | `test (ubuntu-latest)` |

A settings file names its target with a `target` key; `settings.json` predates
the key and its absence means `windows/amd64`. Inside a bundle the settings and
weights are always stored as `settings.json` and `historical-weights.json`.
The JSON schema identifiers keep their historical `entire-graph.windows-ci.*`
prefix for all targets; the target is carried by `targetEnvironment`.

## What bounds the wall time

These historical measurements used twelve shards per target. Use them as
reference points when comparing runner types, shard counts and cache states.

- On Depot Windows, runner startup took 80–175 seconds at each of two stages,
  first for compile-and-plan and again for the shards. Together these waits
  accounted for over a third of the elapsed time. Tests took 100–140 seconds.
- On GitHub-hosted macOS, checkout, Go setup and bundle download typically
  took 50–60 seconds before 70–130 seconds of tests. Runner speeds varied
  by up to 40% between jobs.
- In [run 42840857648](https://github.com/entireio/entire-graph/actions/runs/42840857648)
  and [run 42843364246](https://github.com/entireio/entire-graph/actions/runs/42843364246),
  all twelve macOS shards and the non-heavy job started 2–4 seconds after
  planning finished. Those runs demonstrated capacity for at least thirteen
  concurrent jobs. Measure queue delays again under concurrent PR load.
- The macOS compile-and-plan step took 117 seconds cold and 22 seconds warm.
  That difference is why the job keeps a dedicated Go build cache. PRs only
  restore the newest entry. Pushes to main also save a fresh entry under the
  commit. Go checks build inputs before reusing compiled packages.

## Measuring time to merge

The Go inventory and Rust companion build in parallel on each target. Shards
and non-heavy packages wait for both. The aggregate then waits for all shards,
non-heavy packages and native vet. Include runner queues and the aggregate's
own verification time when comparing changes. All three targets use
standard hosted runners. Other PRs can contend for the same capacity.

### Compare a native subset with the full suite

The optional `native shadow (windows)` and `native shadow (macos)` jobs run on
manual dispatch or when the PR already has the `native-shadow` label at the
time of a PR workflow trigger. Adding the label alone does not trigger a run.
Each job shares the prepare and companion prerequisites of its target's
shards. Neither required aggregate depends on the experiment.

[The selection](native_shadow.py) lists exact Go roots for the optional
sample. The experiment runs one shard per target using the same compiled
binaries and companion as the full run. It checks the binary listing against
the complete inventory and the events against the selected roots. A missing
name fails the experiment. The `windows-shadow` and `macos-shadow` artifacts
contain the selected plan, deferred names, execution evidence and verification
report. Required shards cover all deferred roots on their assigned hosts.

From this checkout, use authenticated `gh` and the numeric run IDs at the end
of Actions URLs. For example, reproduce the three baseline runs with

```sh
python3 tools/ci-bench/windows-production/merge_time.py 51328294336 51329862098 51331139937
```

- `required` measures seconds from workflow creation through the last successful
  check required by the current main ruleset. Include all attempts of each run.
  A new required check outside this workflow will show up as missing.
- `shadowInputs` measures when both shadow jobs, native non-heavy tests and vet,
  Rust tests and all remaining required checks finished. It omits the full
  native aggregates. A future gate would still need final verification and
  packaging checks. This timing alone cannot establish merge readiness.
- The baseline includes every completed, uncancelled PR run where all required
  checks passed. `nonRequiredFailureRuns` lists the run numbers where the
  workflow still failed. `prOutcomes` counts overall PR workflow conclusions.
- Compare `pairedRequired` and `pairedShadowInputs` on the same baseline runs
  where all shadow inputs also passed. A failed shadow job excludes that pair
  while preserving the required timing. An unrelated optional failure leaves
  both samples intact. The report uses the median and nearest-rank p95. The
  three baseline runs above predate shadow jobs, so they have zero pairs.
  Inspect failures individually, including initial attempts that passed on retry.

Sample concurrent PRs as well as quiet periods. The experiment itself adds
one native job per target and can increase queueing. Keep full checks in
place during comparison. The rollout targets are a median of at most six
minutes and a p95 of at most eight minutes through the last required check.

## What the verifier trusts

The verifier is told one thing that is not evidence: the commit CI ran for
(`--expected-repository-sha`, `github.sha` in the workflow). Evidence rewritten
consistently for another commit is refused.

The bundle's inventory is not the only witness of what exists to be run. Each
shard asks its own copy of each assigned test binary for `-test.list` and
records the names. The verifier requires the complete compiled listing,
including roots assigned to Linux. The non-heavy job records its own
`go list ./...` and the verifier requires it to equal the bundled package
inventory. A root or package that
compile-and-plan failed to inventory therefore fails verification even though
the bundle agrees with itself. What remains trusted is `go list`, the test
binary's own `-test.list`, and that the binaries (pinned by SHA-256 from
compile-and-plan to every shard) were built from the checked-out commit.

A run expression is checked the way `go test` applies it: `-test.run` searches
each name, so only the expression's own `^` and `$` stop `TestA` from also
selecting `TestAB`.

## Mutation check

`mutation_check.py` holds a list of fail-open edits of the harness: accept a
root that never ran, skip a hash comparison, ignore an exit code, drop an
anchor from a run expression, and so on. It applies each to a temporary copy,
runs the harness unit tests against it, and fails unless every edit is caught.
An edit that survives means a guarantee has no test; an edit whose anchor text
is gone means the list is stale. It runs in CI as `harness-mutation-check`
on three disjoint slices of the list. Each slice first checks the unmodified
harness. Run all mutations locally with

```sh
python3 -B tools/ci-bench/windows-production/mutation_check.py
```

`tests/test_verifier_guarantees.py` and `tests/test_runner_guarantees.py` hold
one test per guarantee, each on a tiny synthetic bundle and for all targets:
start from evidence that verifies, change one thing, and require the verifier
or runner to name it.

## Workflow contract

`tests/test_workflow_contract.py` parses `.github/workflows/test.yml` and
compares every job on all targets' test path, key by key and step by step,
with the jobs it builds from one table. Draft events start no jobs. Their
skipped checks have a ` (draft)` suffix so they cannot satisfy a required
check on the same commit. Ready runs keep the required names.

The aggregates and lint use `${{ always() && !github.event.pull_request.draft }}`.
On cancellation they stop the work and report failure, even if every
dependency already passed. In a live run the aggregates still produce
coverage reports after a failed shard. Each aggregate requires every
component to succeed.

The `MUTATIONS` table tests changes to these guards, `continue-on-error`, a
disabling `if`, an `|| true`, a hardcoded shard matrix, a job dropped from
`needs` and removed triggers. It applies each edit to the real file and
requires the contract test to report it. Changing the test path means
changing that table in the same commit.

Action references are compared by name and pin strength, not by release, so a
version bump needs no change to the table. `actions/checkout`, `setup-go` and
`setup-python` may name any full release tag (`vX.Y.Z`) or a commit SHA, never
a moving ref such as `v7` or `main`. The actions that move artifacts and caches
between jobs must stay on a 40-character commit SHA. Swapping an action for a
different one, or loosening a pin, fails the test.

CI runners have no YAML library, so `tests/workflow_yaml.py` reads the subset
of YAML the workflow is written in and refuses anything else with the line
number. Where Ruby is installed, a test checks that it parses the workflow
exactly as Ruby's YAML parser does.

Job timeouts follow from the harness's 30-minute package timeout: a Linux or
macOS shard, or a non-heavy job, is cut at 35 minutes, so a hung test is
normally reported by the test binary's own timeout and goroutine dump, and a
hang cannot hold a required check much longer than that.

Windows shards are cut at 15 minutes. A job cut by its timeout keeps neither
its log nor its evidence, and on Windows nothing outside a test binary can
make it print its goroutines, so `run_shard.py` watches each launch itself
(`watchdog.py`, enabled by `--test-timeout 5m --shard-budget 13m
--budget-start <job start> --job-timeout 15m` in the workflow). It reads the
test2json stream as it arrives and stops the launch when one test has run over
the per-test timeout (time paused for `t.Parallel` does not count), when no
test is running and the stream has been silent that long, or 13 minutes after
the job started. A passing Windows shard takes about five minutes (309s median,
705s the slowest over 640 passing jobs), so a hang is stopped five minutes
after it starts and the budget only bounds a shard that is slow throughout.
A shard must not wait on a hang for more than twice its usual run time: a
shard that hangs by its usual end, about five minutes in, is stopped by the
per-test or silence timeout by about ten or eleven minutes. The 13-minute
budget applies only to a shard that keeps making progress the whole time, and
an 11-minute cut would stop healthy shards (up to 705s) about once in ten runs,
the rerun cost this watchdog exists to remove; the 15-minute job timeout, down
from 35, is the backstop behind it. It
then reports the overdue tests by name as a workflow error and dumps every
running test with its last output lines (with workflow commands suspended)
before it lists the launch's process tree, then prints that tree, writes the
same report to `<launch>.watchdog.json` in the shard evidence, kills the tree,
and fails the shard. The stop has one deadline, `--job-timeout` less the
budget less a minute for the evidence upload (one minute here): the process
listing gets at most a short share of it, and a stop that fires after the
budget still ends by budget
plus that deadline. The kill does not depend on the listing: the system
kills the whole launch tree itself (`taskkill /T` while the launch is alive
on Windows; elsewhere the launch leads its own process group), so a failed
listing cannot leave the hung test binary running behind its `test2json`
launcher, and the processes the listing did find are killed too, including
any whose parent already exited. A stopped launch always reports exit code
124, whatever code the killed process left. The workflow contract test checks that budget, stop
deadline and upload minute fit the job timeout. A spent shard budget also
skips the shard's remaining launches. The heartbeat line names the
longest-running test. Without those options the
runner launches exactly as before, which is how Linux and macOS shards run.

## Semantics

A target's settings file is its only tuning surface. The defaults preserve
`go test` semantics: shuffle is off, `-parallel` and `GOMAXPROCS` are unset,
and every shard has a 30-minute package timeout. Historical timings only seed
known roots. The inventory produced from the current compiled binary is
authoritative, so a newly added root is always included with the configured
default weight.

Direct test-binary launches preserve the environment and lifecycle details
that `cmd/go` supplies: `PWD` is the absolute package directory, the active
`GOTOOLDIR` is first on `PATH`, and `-test.paniconexit0` is unconditional.
The companion builds in parallel with the Go inventory. Shards download
that executable and the compiled Go bundle, skip restoring the Go module
and build caches, and clear the Go test-result cache before execution.
The non-heavy and vet jobs share the default setup-go key with the build
jobs to avoid saving a second copy under a different dependency path.
Before and after prepare, shard, and non-heavy execution, the harness
requires a clean tracked worktree and an unchanged commit.

The target identity is fixed to the native target with `CGO_ENABLED=1` through
every inventory, plan, runner record, and verification boundary.
One invocation of `inventory_testmain.go` reads the target-selected
`TestGoFiles` and `XTestGoFiles` for all packages. It reports runnable roots
for non-heavy packages and lifecycle declarations for heavy packages. Each
heavy package listing must match the files used for this inventory.
Settings pin each top-level `TestMain` declaration by filename
and the SHA-256 of its exact AST source range after LF normalization. That
makes lifecycle-hook drift fail closed while remaining stable across LF and
CRLF checkouts. All targets pin the terminal package’s offline setup.
Windows pins its existing `*_windows_test.go` entry points.
Linux and macOS pin the CLI and semantic package entry points. macOS also
pins the corpus and Git fixture setup that shortens default temporary paths.
Linux pins the offline setup in those two packages.
Any new or changed declaration fails the prepare job until reviewed and pinned.

## Command-line budgets

A shard selects its roots with one `-test.run` expression and the harness
refuses to batch implicitly, so each launch is measured against the limit of
its target and fails closed above it.

On Windows the limit is `CreateProcess`'s 32767 UTF-16 units for the serialized
command line; the setting is 30000.

On macOS the constraint is `execve`'s argument area, `ARG_MAX` (1048576 bytes;
`getconf ARG_MAX`, `NCARGS` in `<sys/syslimits.h>`). That area holds the
NUL-terminated argv strings, the environment strings, and one pointer per
string, and Darwin has no separate per-argument limit. `commandLineLimit` is
therefore an argv budget in bytes: 262144, a quarter of `ARG_MAX`, which leaves
three quarters for the environment and pointers (a settings file may claim at
most half). Each launch additionally records `execArgumentAreaBytes` (argv plus
the runner's actual environment plus pointers) against
`execArgumentAreaLimit` (`sysconf(SC_ARG_MAX)` on that runner) and is refused
if it would not fit; the verifier requires both records.

## Artifact transport on macOS

`actions/upload-artifact` stores files without POSIX modes, so downloaded test
binaries are not executable. `run_shard.py` first matches each binary's SHA-256
to the plan and only then restores the owner execute bit, recording
`executableBitRestored`. The mode is not part of the verified identity; the
bytes are.

## Verification

The verifier runs inside each target's aggregate job (the required check
`test (<os>)`), whenever the plan exists, and the job's last step then requires
every component job to have succeeded. Running it there rather than in a job
of its own saves one runner start at the end of the critical path.

Each aggregate verifies the following conditions against its own evidence.

- Shards partition the assigned roots exactly once. Every compiled root
  must be assigned locally or appear on the reviewed Linux-only list.
  Linux assigns those roots locally and requires them to pass.
- Each assigned root has one top-level run and one terminal pass or
  permitted skip. Package processes start and finish with the planned
  multiplicity. Each non-heavy package has one test run.
- Binary hashes, repository and toolchain identities, metadata exits and
  command budgets agree. Prepare and each expected operation, cache
  clean, planned invocation and non-heavy test must report zero.

Each target runs `go build ./...` and `go vet ./...`. The harness uses
`-vet=off`, so the required aggregate includes vet through a separate job on
Windows and a step in the non-heavy job on Linux and macOS. Each aggregate
also requires the non-heavy job to pass the harness selection above.

## Historical weights

Linux initially uses the macOS timings to balance shards. Each target inventories
its own compiled tests, so weights never determine which tests run.
A weight is a root's top-level elapsed time on the real CI runner, and the
planner balances estimated wall time rather than summed weights. A shard runs
one test process per heavy package, and `go test` runs a binary's serial roots
one at a time and then its `t.Parallel()` roots together, so the planner
estimates each process as

    serial elapsed + max(longest parallel root, parallel elapsed / parallelism)

and gives each root, slowest first, to the shard that would finish soonest
with it. The weights file marks the roots that call `t.Parallel()` and records
the `parallelism` that best explains the measured process times (about 2.15 on
the three-core hosted macOS runner and 2.75 on Windows). Planning by summed
elapsed instead made a shard of serial `internal/sem` roots look equal to one
of overlapping `internal/cli` sweeps, and it took half as long again. A weights
file without those fields plans every root as serial, which is plain
longest-processing-time-first.

Roots below half a second are not recorded and use `defaultWeightSeconds`,
which is set to their measured mean (0.05 s) so that the thousands of quick
roots do not outweigh the slow ones.

Refresh the weights from a green run whenever the shards drift apart, or after
adding or splitting a slow test:

```sh
H=tools/ci-bench/windows-production; E=$(mktemp -d); RUN=<run id>
gh run download "$RUN" -D "$E/macos" -p 'macos-test-shard-*'
gh run download "$RUN" -D "$E/windows" -p 'windows-test-shard-*'
python3 -B $H/refresh_weights.py --target darwin/arm64 --run "$RUN" \
  --evidence "$E/macos" --output $H/historical-weights.darwin-arm64.json
python3 -B $H/refresh_weights.py --target windows/amd64 --run "$RUN" \
  --evidence "$E/windows" --output $H/historical-weights.json
```

`refresh_weights.py` refuses evidence that is not one complete, successful run
of the named target (a missing shard, a nonzero exit, two commits, or a root
with more than one terminal event), so a partial download cannot skew a plan.

A shard cannot be shorter than its slowest root. When one root approaches half
of a shard's time, split it into several top-level tests that together make
the same assertions; the planner can then spread them. One slow runner in the
evidence run inflates the weights of the roots it ran, so prefer a run whose
shards finished close together.

## Focused local checks

```sh
mise run test:focus -- --plan ./internal/cli TestQueryAnyScriptFirstResult
mise run test:focus -- ./internal/sem TestSearchRepositoryGitPreselectionKeepsFallbackTiers/morphology
mise run test:focus -- ./internal/corpus cases/swift corpus/case-0277
```

`run_focused.py` compiles just the requested package and checks literal
root names against the executable's listing. It accepts exact subtest paths
and maps corpus fixtures to their current group. A preview checks only the
roots. Available CI weights are elapsed times for whole top-level tests on
the named platform. Their sum can overstate local time, especially when
selecting a subset of a group.

The runner uses the same working directory, executable protocol and
`test2json` events as CI. It keeps the complete log at the printed local
path. A missing, skipped or unfinished selection fails, as does an
unexpected sibling. Skipped descendants of selected parents are counted.
Use the full gate for release and CI coverage.

## Running a target locally

Use a clean committed checkout on the target platform. This macOS example
uses a private Go cache because each CI step clears the test cache.

```sh
H=tools/ci-bench/windows-production; O=$(mktemp -d); SHA=$(git rev-parse HEAD)
mise run build:rust
export GOCACHE="$O/go-cache" ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
python3 -B $H/prepare.py --target darwin/arm64 --repository "$PWD" --output "$O/bundle" \
  --settings $H/settings.darwin-arm64.json --weights $H/historical-weights.darwin-arm64.json \
  --expected-repository-sha "$SHA"
for i in $(seq 0 11); do
  python3 -B $H/run_shard.py --target darwin/arm64 --repository "$PWD" --bundle "$O/bundle" \
    --output "$O/shards/macos-test-shard-$i" --shard-index $i --expected-repository-sha "$SHA"
done
python3 -B $H/run_other.py --target darwin/arm64 --repository "$PWD" --bundle "$O/bundle" \
  --output "$O/other" --expected-repository-sha "$SHA"
python3 -B $H/verify_results.py --target darwin/arm64 --bundle "$O/bundle" \
  --shard-results "$O/shards" --other-results "$O/other" --output "$O/verification.json" \
  --expected-repository-sha "$SHA"
```
