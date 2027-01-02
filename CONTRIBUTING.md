# Contributing to Entire Graph

Thanks for taking the time. Issues and pull requests are both welcome, and
external contributions are a meaningful share of what lands here.

## Prerequisites

- **Go 1.27.5 or later.** This is the minimum toolchain version required
  by `go.mod`.
- **cgo, with a working C toolchain.** Entire Graph compiles 13 tree-sitter
  grammars from C sources vendored under `internal/sem/`, so a build with
  `CGO_ENABLED=0` fails rather than degrading. Install `gcc` or `clang` on
  Linux, the Xcode command line tools on macOS, and a MinGW-w64 toolchain on
  Windows. Go turns cgo **off** when it finds no C compiler, so the first
  symptom is usually not a link error but

  ```
  imports github.com/entireio/entire-graph/internal/sem/grammars/clojure:
  build constraints exclude all Go files in .../internal/sem/grammars/clojure
  ```

  one line per vendored grammar (`GOOS=windows CGO_ENABLED=0 go build ./...`
  reproduces it anywhere: 14 of them). Undefined references to `tree_sitter_*`
  symbols are the other shape of the same cause. Released binaries are
  unaffected; this is a prerequisite for building, which on Windows means
  installing MinGW-w64 before the repository compiles at all.
- **Stable Rust, Cargo, a C++ compiler and Python 3.9 or later.** The
  [Rust engine guide](docs/rust-engine.md) covers native builds and goldens.
  Make parser and resolution changes in `rust/graph-core`. The Go host
  handles input, commands, storage and caching.
- **Git 2.36 or later** on `PATH`, which is also the runtime requirement.

```sh
git clone https://github.com/entireio/entire-graph.git
cd entire-graph
python3 scripts/graph-core.py build
go build -o entire-graph ./cmd/entire-graph
./entire-graph version
```

## Preparing a pull request for review

Push early and open a draft. Before requesting review, use the following
commands to reproduce the relevant CI checks locally.

```sh
gofmt -s -l .          # must print nothing
go vet ./...
go build ./...
python3 scripts/graph-core.py test
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test -timeout 30m ./...
sh scripts/gen-notices.sh --check
```

`go test ./...` exercises the full suite and can take several minutes on a cold
cache. CI additionally runs the POSIX shell suite
(`sh scripts/entire-graph-statusline_test.sh`), a sharded Windows run, and the
`risk-gate` workflow, which runs the GitHub Action in `action.yml` against a
fixture pull request (`python3 -I -m unittest discover -s action -p '*_test.py'`
covers its comment script locally).

The `merge-base compare` workflow builds your pull request's merge base and
head and fails when a symbol or relation the merge base records on the fixture
corpus is gone at the head, unless you list it with a reason in a new file
of your own under `tools/mergebasecompare/intended-removals/`. Drafts run
this check. Wait for it to pass on the current head before marking a
parser or resolver change ready for review. Run `mise run compare:merge-base`
locally only to reproduce a CI failure (see `tools/mergebasecompare/README.md`).

## Changes that need more than code

- **A new vendored grammar or a new Go dependency** changes what is statically
  linked into the released binary, so it changes third-party attribution.
  Regenerate with `sh scripts/gen-notices.sh` and commit the updated `NOTICES`.
  The generator refuses to classify a license it does not recognize; if it
  stops on yours, add the classification deliberately rather than relaxing the
  check. Release archives are immutable once published, which is why this is a
  blocking CI check rather than a release-day step.
- **Vendored grammars** under `internal/sem/grammars` record their origin in
  `internal/sem/grammars/grammars.json`. Refresh one with
  `go run ./cmd/grammar-refresh -lang <name> -ref <tag|branch|commit>` (add
  `-url` for a new grammar); it needs the network, and its output is committed.
  The go-tree-sitter runtime loads ABI 13-14 only. An entry's `local_build`
  block makes the tool build the grammar instead of copying it: each `copy`
  entry places a file upstream keeps outside the grammar directory (`from`,
  relative to the repository root) inside it (`to`), read from the revision
  being vendored; `patch` (a path under `internal/sem/grammars`) is then
  applied to the checkout, and the parser is regenerated with
  `npx tree-sitter-cli@<tree_sitter_cli> generate --abi 14`. An entry sets
  `generate_args` only to override those arguments. Pass `-generate` to add
  that block to a grammar whose release ships only ABI 15. Generating needs
  Node.js (`npx`) on `PATH`.
  Regenerating the recorded revision reuses the recorded CLI version, so the
  output matches the vendored files exactly. A new revision uses
  `tree-sitter-cli@latest` and records the version it ran. `-tree-sitter-cli
  <version>` overrides both. Tree-sitter can currently still generate ABI 14,
  but a future release may drop it. If the tool then reports an ABI it cannot
  vendor, pin an older CLI with `-tree-sitter-cli`. Any other difference from
  upstream belongs in the entry's `copy` list or patch. Keep the patch to the
  local edit itself and never embed a copy of an upstream file in it: a saved
  copy still applies to a newer revision and silently pairs the new parser
  with the old file. A refresh to a new revision needs no manual edits while
  the copies and the patch still apply; when upstream has moved on, the tool
  stops and the entry must be updated. The manifest accepts only keys the
  tool knows. Check the entry's `note`, regenerate
  `NOTICES`, and bump the grammar's language identity revision under
  `internal/identity/revisions/languages/` in the same commit when parse
  results change (see "Which identity revision to bump" in `AGENTS.md`).
- **User-visible behavior** gets a changelog fragment: one file,
  `changelog.d/<section>/<name>.md`, holding the entry without its leading
  `- `. Do not edit `CHANGELOG.md`; the `changelog` pull request check fails a
  direct edit, and a shipped change without a fragment unless the description
  has a line `Changelog: none`. `mise run changelog:release <version>`
  assembles the fragments into `CHANGELOG.md` at a release, and tagged
  releases publish that section verbatim as their release notes.
  [`changelog.d/README.md`](changelog.d/README.md) has the details.
- **A test that creates a symlink fixture** must skip where the host withholds
  the privilege rather than fail. An ordinary Windows account without Developer
  Mode refuses `os.Symlink`, and nothing a pull request is checked on can see
  that: CI runners and Developer Mode machines both grant the privilege, so
  such a test stays green everywhere it is checked and fails only for a
  contributor. Three forms are in use and all are correct --
  `skipIfSymlinksUnrepresentable(t)` before the fixture, which
  `internal/agentsetup`'s fatal `symlinkForTest` helper requires and
  `TestSymlinkFixturesProbeFirst` enforces from source; `t.Skipf` on the
  `os.Symlink` error itself, which is what `internal/sem` uses; and a
  `runtime.GOOS == "windows"` skip for a test that is specifically about Unix
  symlink spelling. `t.Fatal` on that error is the one that is wrong. Audited
  across `internal/sem` 2026-11-19: of 75 fixture sites, 23 are in files that
  are never compiled on Windows, 34 skip on refusal, 17 sit under a Windows
  skip or a probe, and the remainder is a background goroutine that returns.
- **Benchmark numbers** carry a documented provenance standard. Read
  `bench/memory/README.md` and `docs/benchmarks.md` before adding, changing, or
  quoting one, and never quote a number that has no registered run behind it.

## Pull request conventions

- Commit subjects follow Conventional Commits with a scope, matching existing
  history: `fix(sem): ...`, `feat(cli): ...`, `docs(readme): ...`,
  `chore(ci): ...`.
- Keep a pull request to one concern. Large mechanical changes are easier to
  review split from behavior changes.
- Describe how you verified the change, including the command you ran. A claim
  with no command behind it will be asked for one.
- GitHub can suppress pull request checks when a branch conflicts with its
  base. For a ready pull request from this repository, a scheduled check
  can post a neutral `Merge conflict observed on PR #N` notice. When a pull
  request run starts, the file diagnostic can still name conflicts with a
  changed base or another ready base. Resolve any conflicts and push
  again. Drafts run the comparison. Marking a draft ready starts the other
  applicable checks.
- Report a suspected vulnerability privately as described in
  [SECURITY.md](SECURITY.md), not in a public issue.

## Repository orientation

| Path | What lives there |
| --- | --- |
| `cmd/entire-graph/` | CLI entry point |
| `internal/cli/` | Command parsers, help text, and output formats |
| `internal/sem/` | Semantic analysis, parsers, caches, and vendored grammar sources |
| `internal/gitutil/` | Git object and worktree access |
| `docs/` | Public documentation and accepted ADRs |
| `bench/` | Benchmark harnesses, results, and their provenance records |
| `scripts/` | Release build, notices generation, and shell test suites |
