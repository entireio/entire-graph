# CI coverage and elapsed time

## Measuring a head

Use the push start in UTC and the last completion on that exact head.
Record readiness separately when a draft becomes ready. The comparison runs
on the draft and survives that transition. Include every attempt, queue,
setup, artifact transfer, verification and teardown. Sum each job's start
to completion for runner minutes. Never count a cancelled or incomplete
head as passing. Record approvals and review separately.

Report lint, the three builds, the three native test aggregates and both
status line checks separately from time through the final validation job,
including hosted analysis. Keep run IDs, timestamps, observed counts,
runner minutes and planning estimates with the pull request. Main omits
pull request parity.

## Work and gates

- Each target compiles and lists its own tests. Compare terminal events by
  platform, package, test and outcome, including subtests and native skips.
  The [native harness](../tools/ci-bench/windows-production/README.md)
  checks compiled inventories and process exits at each aggregate. Only
  Linux requires the full fixture replay. Both native hosts require a
  passing fixture in partition 00. Linux uses 12 shards, macOS uses two
  and Windows uses four.
- [Platform selection](../tools/ci-bench/windows-production/README.md#which-tests-run-on-each-target)
  runs every portable table and the complete corpus on Linux. Other
  hosts run named native exceptions and check omissions against Linux. The macOS non-heavy job and Windows
  companion job run Rust assertions for Git configuration and filename
  constraints. Keep native allocation probes, paths, mounts, permissions,
  executable launch, process management, shell integrations, vet and builds
  on their targets.
- Three mutation groups each run an unmodified control and all selected
  unit modules per edit. A stale or surviving edit fails its job.
- Release library and documentation, binaries, and integration and example
  targets run independently with locked dependencies. Keep the full binary
  rerun and both partial selectors. The release gate requires all three.
  The race guard, alternate encoder, lint, notices, benchmark guards, hook,
  summary and adapter tests retain their separate configurations.
- One parity build supplies digest-checked tools to 16 workers. The four
  original gates require every input, profile, applicable selector, fresh
  and cached stage, edit and ledger decision. See the
  [replay contract](../tools/phase1/README.md).
- Advisory analysis reuses the build-input cache and recomputes reports.
  The merge-base workflow builds both revisions and its tool, compares
  eight shards and checks the complete report on drafts too.

## Release scoping

Four native Linux amd64 workers build the base, Python, TypeScript and core
revision states through the release script. The Python worker also builds
the branch host and the TypeScript worker builds the nightly host. Each
checks that its second archive contains the same companion as its release.
Independent Go dependencies can compile while the native engine builds.
Only the release script links the host with its staged companion.

The `release scoping` gate requires all four uploads and verifies their
digests before running the six host and companion pairs on Linux amd64.
One fresh cache serves both repositories in the original order. The gate
checks revision changes, reuse, miss reasons and warm hits, and fails if a
host installs a fallback copy instead of using its archive companion.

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
