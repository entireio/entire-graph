# Standalone correctness check

The repaired fast snapshot emits a `HANDLES_ROUTE` relation from the Express
function `home` to `external:route:/hello`. The [regression test](../test_snapshot.py)
checks that specific relation and compares all 31,241 output bytes with
Production Go. The earlier comparison of three large repositories missed
this defect because none exercised this registration in a way that changed
the output.

## Which production assertions ran against Rust?

The final run of `internal/sem` used the [test adapter](README.md) with
Cargo's release build and the `parity` feature. All 2,822 tests and three
fuzz seed suites ran in one invocation. **2,802 passed, 23 skipped and
none failed.** Of those, 289 tests invoked Rust. The rest ran in Go or skipped.

| What the original test exercised | Top-level tests |
| --- | ---: |
| Rust parser results | 277 |
| Typed Rust fast snapshot records | 11 |
| Cancellation of the Rust process, with no records returned | 1 |
| No Rust call, including skips | 2,536 |

The parser handled 1,260 requests. Five requests with cancellable contexts
stayed in Go. A test can exercise both engines. A targeted Cargo rerun
passed all 301 selected tests, including the same 289 that invoked Rust.

An earlier full run used an isolated Rust test build linked to the pinned
native grammars. One Go-only test,
`TestBuildReferenceIndexBudgetRejectsBufferedResults`, ran out of time
before reaching its assertion. It passed in isolation with the same adapter,
with unmodified Go and during the final full run.

The [run data](results.json) lists tests by API, build digests and retries.
The ordinary standalone binary has no raw parser test protocol.

## What the byte comparisons establish

The separate input capture ran the Go suite with a passive recorder. Its
first invocation reached the package timeout. The remaining tests and fuzz
seeds ran separately. All eight failed Go tests passed in isolation. Their
original outcomes are preserved in the run data. The combined
`coverage.py` command exits with status 1 because it retains this failed
capture attempt, even though the final package run and byte comparisons
both passed.

The recorder collected 2,686 distinct input captures. Seven contained no
source. After deduplication, 1,179 top-level tests contributed **2,364 unique
trees**. Both executables produced identical NDJSON on every tree, including
record order, symbol identities, relation metadata and diagnostics.

The suite exposed additional defects in module and call resolution,
F# interpolation and escaped identifiers, C++ specialization aliases,
Swift declaration kinds and depth diagnostics. The direct tests also caught
missing declaration lines and an incorrect cancellation error in the adapter.

The comparison needed retries. On three deep parser inputs Go sometimes
returned `E_PARSE_TIMEOUT` instead of the expected `E_PARSE_DEPTH_EXCEEDED`.
The Go parser tests passed with Rust results on those inputs. The final replay
reused completed comparisons by binary digest and repository root and
retried timed-out inputs with both executables. No differences were filtered.
Three fixtures originally intended to test deadlines exceeded the replay
runner's initial outer timeout when run to completion. The largest,
`TestTF142DeadlineInterruptsInFlightFileParse`, produced 1,126,658,282
identical bytes. The longer replay timeout did not change parser limits or
the deadlines in the original tests.

The default release binary also matched 29 golden trees and the saved
Production Go streams on all three original uncapped repositories.
The Go binary and output hashes match the [original experiment](../trials.json).

| Repository | Identical output bytes |
| --- | ---: |
| Angular 19.0.0 | 108,602,365 |
| Kubernetes 1.32.0 | 409,766,489 |
| Linux 6.12 | 2,182,371,026 |

The release unit suites passed 87 tests with default features and 91 with
the parity feature. Seven tests of the Python harness passed.

## Limits

These comparisons cover complete committed-tree snapshots under the fast
profile. The replay builds a committed tree from captured bytes, even for
tests that originally requested another profile, cancellation or worktree
behavior. Its results cannot establish those other behaviors. Full-profile
relations, search, store and cache internals still use Go. The port has
no independent equivalent for every API under test. No new performance
measurements were taken during this check.
