# Go comparison pilot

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

The routed provider currently rejects cached inputs. Its update check is
reported as unsupported. This pilot samples the provider and public
boundaries. Intermediate merge stages, whole-package type checking, routed
incremental reuse and family performance gates remain open. No family
selection or default changes as a result of this run.
