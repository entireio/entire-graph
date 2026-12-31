# CI coverage and elapsed time

## Measuring a head

Use the push start in UTC and the last completion on that exact head.
Record readiness separately when a draft becomes ready. The comparison runs
on the draft and survives that transition. Include every attempt, queue,
setup, artifact transfer, verification and teardown. Sum each job's start
to completion for runner minutes. Never count a cancelled or incomplete
head as passing. Record approvals and review separately.

For historical runs without a push timestamp, the first workflow creation
gives a lower bound. These runs on December 31 use that bound. The nine
required checks are lint, the build and test for each of the three platforms,
and the two status line checks. The last column sums all active validation
jobs including hosted analysis. Main does not run pull request parity.

| Head | UTC start to last validation | Required seconds | All seconds | Runner minutes |
| --- | --- | ---: | ---: | ---: |
| fd898422f | 16:54:45 to 17:19:04 | 1441 | 1459 | 440.1 |
| 37710a295 | 18:15:53 to 18:34:54 | 752 | 1141 | 363.8 |
| 31006bbed (main) | 18:39:46 to 18:53:13 | 727 | 807 | 288.6 |

## Work and gates

- In test run 53015297462 the heavy and remaining root counts were
  5,191 + 382 on Linux, 5,176 + 380 on macOS and 5,178 + 373 on Windows.
  Each native build produces its own inventory. Compare terminal events by
  platform, package, test and outcome in the shard and other event files,
  including subtests. Keep platform skips visible. Compare the compiled
  inventory, process exits and fixture replay at each aggregate. Native
  build, vet, harness tests and optional shadow selections remain distinct.
- Windows shard 10 took 587 seconds after a 125-second start delay.
  The same roots now use 28 shards instead of 16. Regenerate the weights
  with `refresh_weights.py --evidence DIR --run 53015297462 --output FILE`
  on the 16 downloaded shard directories. Linux and macOS retain 12 each.
- The mutation step took 644 seconds. Three groups exercise all 108 edits.
  Each runs its own clean control and all selected unit modules per edit.
  The workflow tests pin the partition. An unrecognized or surviving edit
  still fails its job.
- Release compilation consumed 462 seconds before unit and integration
  tests. Library and documentation, binaries, and integration and example
  targets run independently with locked dependencies. Keep the full binary
  rerun and both partial selectors. The release test gate requires all three.
  The race guard, alternate encoder, lint, notices, benchmark guards, hook,
  summary and adapter tests retain their separate configurations.
- In parity run 53015297607 each shard built its own replay tool. The
  slowest comparison step took 1,101 seconds. A single build now supplies
  digest-checked tools to 16 workers. The four original gates still require
  3,259 inputs, 9,777 profiles in total, every applicable selector, fresh
  and cached stages, edits and all ledger decisions. See the
  [replay contract](../tools/phase1/README.md).
- The advisory analysis spent 397 seconds rebuilding the companion.
  It now uses the existing build-input cache. Reports and results are
  recomputed. The merge-base workflow still builds both revisions and its
  tool, compares eight shards and checks the complete report on drafts too.

## Other triggers

The workflow files define the exact event and path filters. Keep these
independent checks in the inventory even when a particular head omits them.

| Workflows | Coverage |
| --- | --- |
| bench-memory-deps, bench-memory-guards, bench-memory-kit | Locked dependencies and reconstructed imports, retry and metadata guards, reproducibility |
| brain-seam, risk-gate | Consumer compatibility, scripts, two fixture pushes and release installation on supported platforms |
| changelog, merge-conflict, merge-conflict-script, ready-conflicts | Fragment policy, mergeability including queue and reusable calls, script regressions, scheduled diagnosis |
| lazy-fetch-git-matrix, release-scoping, release | Boundary versions, cache isolation across real releases, pins, native archives, smoke and distribution checks, publication on release events |
| security, scorecard | Dependency policy and seeded failures, allow-list, action pins and readiness guards, scheduled and policy-event analysis and upload |
| nightly, locomo-nightly | Scheduled or manual tag and archive, repository-path corpus replay and benchmark reporting |

Path-specific release and scoping runs 52922689711 and 52922689758
took 1,374 and 1,438 seconds. These are separate from the common ready
path. A warm companion hit cannot predict a cold build or queue time.
