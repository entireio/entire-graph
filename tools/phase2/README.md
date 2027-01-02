# Historical incremental comparisons

The following notes describe the pre-switch development tree. The old
comparison commands require its separate implementations. Do not use them
with current binaries. Current checks use the independent public reference
in [the fixture workflow](../phase1/README.md) and incremental index tests.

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

## Host pipeline, compiler checks and timings

Run these from the root of a local checkout with matching binaries.

```sh
python3 -B tools/phase2/stages.py --bin-dir . --profile full > stages-full.ndjson
python3 -B tools/phase2/selective.py --bin-dir . > selective.ndjson
python3 -B tools/phase2/paired.py --bin-dir . --trials 2 > paired.ndjson
```

Repeat the stage comparison for fast and syntax-only. It builds a temporary
Go overlay and checks each observation point is unique in the source. The
trace records file inputs, decoded relations, normalized endpoints, profile
filtering, deduplication, merged external records, diagnostics and summary.
It checks each sequence and their interleaving, including duplicate rows.
The full run separately replays the raw request before host processing.
Each fixture selects its own family. Trace instrumentation is confined to
the temporary executable and excluded from all timings.

The selective suite changes a body and then removes and restores targets.
It checks ordered rebuild equality and the number of files resolved at each
step. The paired smoke benchmark uses macOS `time -l`, alternates route order
and uses private caches. A trial times a cold full index and one changed
tree for each route, then checks the edit against that route's own rebuild.
These small fixtures include process startup. Real repository measurements
are needed to decide whether to enable a family.

See [native references](oracles/README.md) for language-specific evidence.
The additional scripts use pre-provisioned local images with networking
disabled. Except for the HDL subsets they create synthetic programs. Keep the toolchain version and
image identity alongside the output.

* `compiled.py --image TAG` uses BEAM, Clojure, SBCL, Scala, GFortran,
  GnuCOBOL, Free Pascal, GHC, OCaml and Icarus Verilog. Repeat with
  `--calls` to check target selection before and after redirection.
* `data_oracles.py --image TAG:extras` uses interpreters, format readers,
  SQLite and embedded-language tools. GNU Octave is a MATLAB proxy. XML
  checks inventory behavior.
* `native_calls.py --image-prefix TAG` uses Blood in `TAG:blood`, PHP
  in `TAG:tools`, Zig via the ziglang Python package in `TAG:extras`,
  OpenDream in `TAG:dm` and the local `dart:stable` image.
* `rattle.py --image TAG:rattle` uses the AnTT reference front end.
* `matlab.py --image JDK_IMAGE --jar PATH` uses McLab Tamer's static call
  graph for a double input. It distinguishes indexing a shadowing parameter
  from calling a same-named function. No MathWorks installation is implied.
* `hdl.py --image TAG:tools --sources DIR` uses pinned HDL source subsets.
  See its `CASES` list for exact revisions and expected SHA-256 digests.
  Keep the files in `DIR/CASE/src/PATH`. The script compares distinct graph
  bindings with Icarus elaboration across several tops and flags. Inspect
  conditional macro expansions independently from unconditional bindings.

Each takes `--bin-dir DIR`. A disagreement with a stable old result can
be a correction. Keep the before and after records and independent evidence
for review. A declaration check covers only the named declarations. A match
on one call provides no evidence about unrelated call sites or packages.

`evidence.py DIR` reads per-language NDJSON files named `oracles`, `dotnet`,
`templates`, `compiled`, `data`, `native`, `rattle`, `paired`, `calls`
(the second compiled run), `matlab`, `xaml` and `bindings`, plus
`matrix-PROFILE` and `stages-PROFILE` for each profile, all with the
`.ndjson` extension. It requires one primary result for each registry entry and
the exact expected language sets in the supplemental checks. A missing,
duplicate or unstable reference fails the aggregation. It verifies the
reported reference decisions against the projected records, compares all
ordered stage digests and counts, and checks that body edits reused the two
unchanged files without a resolution fallback. Inspect proxy, tier,
differences, replay and timing fields separately. The HDL subsets, selective
checks and local repository runs have separate inputs and reports.
The report never approves a difference or changes routing.

## CPU snapshot and replay check

Run one profile at a time against locally built release companions. The
optional reference is a build from before the optimization, using the same
identity revisions. Omit it to compare a fresh snapshot with its own replay.

```sh
python3 -B tools/phase2/cpu_projection.py ./standalone-graph --reference /path/to/before --profile full
```

The check makes a temporary Git tree with one input per registered language,
then changes one declaration and its uses. It compares complete output bytes
on fresh, cached and edited inputs. It independently reconstructs the numeric
index from the public rows, checking first-use external ordinals, endpoint
order, kind masks and byte offsets. This small input exercises the compact
offset format. It does not measure repository-wide recall or exercise offsets
above 4 GiB.

The standalone family engine accepts `--resident NEW_INDEX fast|full REPO`
with `ENTIRE_GRAPH_NEXT=all`. Save its stdout alongside the private index.
The index refers to that exact stream and requires a new destination path.
Set `ENTIRE_GRAPH_RESIDENT_CACHE` to a private directory outside the repository
to opt into cross-process reuse, with or without the index. The cache is
specific to the binary, repository, profile and language routing. Set
`ENTIRE_GRAPH_CPU_TRACE=1` for stage times and reuse counts on stderr.
