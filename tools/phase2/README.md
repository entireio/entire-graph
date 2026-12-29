# Incremental comparisons

## Gin pilot

Run from the repository root on a POSIX machine with Python 3.9+, Git,
Go, and a local Gin clone containing commit
`9c081de9cdd1948f521d47d170d18cbc2981c33a`. Supply the directory containing
the matching `entire-graph` and `standalone-graph` binaries.

```sh
python3 -B tools/phase2/gin.py /path/to/gin --bin-dir . > gin.ndjson
```

The script reads local objects through a temporary Git repository. All
edits, commits, cache writes and raw provider captures stay in temporary
storage. It runs no repository code and needs no remote. The four inputs
are the pinned tree, a rename of `bufApp` in `path.go`, an exact revert
with a new commit, and a new caller added to that file on an unseen tree.

Each JSON result identifies the binaries, input, and observations. A
nonzero exit indicates a failed comparison or execution error. A successful
run covers the following checks.

- **Public snapshots.** Two fresh production runs must agree byte for byte
  before comparing with a fresh `ENTIRE_GRAPH_NEXT=go` run. The host uses
  four workers and the full profile. Ordered digests include diagnostics.
- **Provider.** A relay records one fresh, noncompact production request.
  Both production replays and the routed replay receive the same request.
  The comparison preserves array and row order, duplicate records, and
  JSON types. JSON object key order is immaterial. A route probe checks
  the compiled family registry and rejection of an invalid selector.
  Selected file counts come from input headers.
- **Go reference.** The Go type checker enumerates direct calls between
  top-level functions in Gin's self-contained `path.go`. The report keeps
  each site and line. Only the reference is projected to unique caller and
  callee pairs for comparison with public edges. Several sites may produce
  one edge. This check covers endpoints in that file only.
- **Production cache control.** Production indexes all revisions with one
  cache directory. The report includes reuse counters. A cache-enabled
  production snapshot must agree with a fresh one at each revision.
- **Go route update.** A separate cache serves the routed index. Both edits
  must miss the complete index, identify `path.go` as changed, and reuse
  unchanged files. The snapshot must report a replay from the index and
  match all public bytes, including order and duplicate rows.

## Registered languages

Run the matrix from the repository root with a matching host and companion.
Each run prints newline-delimited JSON and exits nonzero on a mismatch.

```sh
python3 -B tools/phase2/matrix.py --bin-dir . --profile full
python3 -B tools/phase2/mixed.py --bin-dir . --profile full
python3 -B tools/phase2/inventory.py --bin-dir . --profile full
python3 -B tools/phase2/provider_updates.py --bin-dir .
```

Repeat the first three commands with `--profile fast` or
`--profile syntax-only` to cover the other profiles. The matrix selects each language's own family. Use
`--language Java` to narrow it or `--route all` to enable every family.
The mixed run uses all families together.

Each isolated repository has an edited file and a control in another
directory, both in the same language. The mixed repository retains the
other languages during a Go edit. The first four steps are the original tree,
one change, an exact revert and a previously unseen change. For both edits
a complete-index hit is a failure. Every unchanged input must be reused.
Each comparison requires the CLI to confirm that the snapshot came from
the index. A silent fallback to a fresh snapshot cannot pass.

In the full profile the matrix and mixed runs also change a literal in a
separate Go function on a fifth tree. The declaration and registration
inputs stay fixed. Every unchanged input must reuse resolution, with one
freshly resolved file and no full fallback. This step tests the ability to
reuse each language after an independent edit. A change within the same
family can still require a whole family pass.

The inventory check derives filenames from the host tables and verifies
every advertised inventory label or its explicit exception. The Rust
route treats Rakefiles as Ruby. Credential-path policy excludes the
synthetic `.env` and `.npmrc` inputs. The check requires both to stay absent.

The provider check runs all three profiles. A separate Go file changes,
leaving every registered fixture eligible for reuse. A private relay captures
both the index update request and the fresh request. Their input frames
are replayed with compact output disabled. In full mode the relay requires
a resolution object for each unchanged path and a replacement for only the
edited path. It rejects resolution frames in faster profiles. The helper
checks the two reuse counts and compares the decoded public rows in order
before the host processes them.

The registry includes XML, which the CLI classifies as inventory-only.
Checks cover the output each input actually produces. Equality with a
fresh snapshot verifies update consistency. Compiler correctness across
whole packages, intermediate merge stages and family performance gates
remain separate questions.
