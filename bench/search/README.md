# Search benchmarks

## Function recall

From a Graph checkout containing the pinned commit, with Python 3.10+, Git
and the two binaries from `mise run build`, run the full measurement with

```sh
python3 bench/search/recall.py
```

This command uses the local Graph history and fetches **two public Git
histories** over HTTPS. It creates shallow, temporary clones without checking
out or running source code. For each revision, the harness copies only its
root `.graphignore` into the temporary worktree. Snapshots, diffs, symbol
lists and searches use the policy of the revision being searched. A revision
without that file clears the previous policy. Links and files over 1 MiB
are rejected.

Only acquisition needs network access. The provider stays offline. Allow
space for one repository and its index at a time. Temporary clones, indexes
and snapshots are removed on success or failure. On POSIX, SIGTERM stops
the active process group and cleans up before exit. The command prints
the report only after all repositories finish.

The Graph pin is `8bfe798bf94b692206a96df8112173521ac464b7`. The Python and
Java pins in [recall.py](recall.py) identify two entries in
`bench/repos.lock.json` **at that Graph commit**. Later edits to the lock,
the current checkout and the tips of the public branches cannot change the
sample. Each fetched HEAD must match its pin.

### How queries get their answers

* **Test name.** At the pin, use the full snapshot's direct resolved calls
  from tests to functions or methods outside test files. Use Go for Graph,
  Python and Java for the other two trees. Select Go `Test` functions with
  a test parameter in `_test.go` files, Python `test_` functions or methods
  in `test_*.py` or `*_test.py`, and Java methods with a `@Test` annotation
  in test files. A test must name exactly one of its targets as a complete
  sequence of identifier words. Split camel case,
  acronyms and separators, remove the leading test marker and every occurrence
  of the target name, then search the remaining words. For example,
  `TestReadHTTPBodyHandlesEOF` calling `ReadHTTPBody` yields `handles eof`.
  Skip empty descriptions. If tests produce the same description, keep it
  only when every matching link identifies the same target. A name-only
  or ambiguous link, an unresolved overload or conflicting answers exclude
  that description. Take up to 50 distinct queries in ascending SHA-256
  order of the query text.
* **Commit subject.** Consider up to 128 non-merge commits reachable from
  the pin in Git log order. Merges count toward fetch depth, so deepen the
  temporary clone if the shallow boundary falls inside that window. Take
  the first 50 eligible subjects. Compare each commit to its parent with
  Graph's semantic diff and search the tree of **that commit**.
  Check the changed declarations against the syntax-only
  symbol stream at that revision, including unchanged overloads. Every
  distinct changed function or method still present, including additions
  and test functions, is an answer. Skip roots, empty subjects and changes
  with no searchable functions. If any answer cannot be identified, skip
  the entire subject and report it on stderr. This includes a body-only
  edit to an unknown subset of overloads on the same line.

Static calls can miss links and a commit can bundle unrelated edits. Interpret
the scores as retrieval quality for this sample of mechanically labeled queries.

### Reading and reproducing the result

Standard output is one JSON array with six rows, one per repository and
query class. Each query runs once with `--head --profile full --index-all-files
--top-k 40 --max-context-bytes 0`. At each cutoff, divide the number of
distinct answers in the first 10 or 40 results by all answers for that query.
Match path, kind, declaration line and qualified name in the searched commit.
For compact related and covering-test results, use the recorded declaration
start. A shared location also requires a matching signature. A result
without enough information to identify the declaration gets no credit.
All results occupy ranks, including repeated hits and non-functions. A
no-match response scores zero. Average the fractions with equal weight per
query. Finding one of three changed functions contributes one third.

Each row includes `recall@10`, `recall@40`, `queries`, the pin, a digest of
the ordered queries and targets, and the number of queries reporting partial
failures. Snapshot partial failures and diff warnings go to stderr. Check
them before interpreting results. A failed command, incomplete snapshot,
revision mismatch or empty class stops the run without publishing a partial
table.

Use `--graph PATH` to score another binary. Use the same `--labels PATH`
for snapshots, symbols and diffs in both runs (defaults to the scored binary). Record
both build revisions and require matching pins, counts and `cases_sha256`
before comparing scores. Keep the corresponding Rust companion beside each
binary or set `ENTIRE_GRAPH_RUST_BINARY` for a shared companion.

Keep reserved queries and their target functions out of tuning. To exclude
them without putting their text in the benchmark, pass the same
`--exclude-sha256 FILE` to both runs. Supply one lowercase SHA-256 digest per
line, computed over UTF-8 `" ".join(value.casefold().split())` for each
reserved query and unqualified function name. A match drops the whole case
before sampling. Without that option no exclusions are applied. Run any
held-out checks separately after tuning ends.

The focused tests use generated local Git histories and the built CLI.
They make no public requests.

```sh
python3 -B -m unittest discover -s bench/search -p 'test_*.py' -v
```

## Corpus-IDF retrieval comparison

`corpus-idf-cases.json` fixes twelve task queries and relevant source-file labels
across three local repositories at exact commits, evaluated with both `fast` and
`full` profiles. Labels were selected from source before running the comparison.
The Python 3.12+ POSIX driver verifies every checkout and gold path before
executing either binary. It exports each pinned tree into a temporary filesystem
corpus; it never fetches or changes the original checkout.

Build the baseline without the corpus-IDF change and the candidate with it, then run:

```sh
python3 scripts/compare-search-ranking.py \
  --baseline /path/to/baseline-entire-graph \
  --candidate /path/to/candidate-entire-graph \
  --manifest bench/search/corpus-idf-cases.json \
  --repo graph=/path/to/pinned-graph \
  --repo brain=/path/to/pinned-brain \
  --repo agents=/path/to/pinned-external-agents \
  --output results.json
```

To compare the two ranking modes within one candidate build, replace
`--baseline /path/to/baseline-entire-graph` with `--compare-rankings`. The driver
runs `--ranking current` and `--ranking graph` on each case and profile, labels
the paired results, summaries and regressions `current` and `graph`, and records
`stats.ranking` for each case. Check `graph.ranking.fallback` to distinguish a
preserved current ranking from a completed rerank.

Both arms search the same exported files with `--worktree --no-cache`, a
fixed 96-file semantic parse limit, `GOMAXPROCS=4`, top-k 10 and a 24576-byte JSON
result budget. This isolates scoring from Git preselection and index reuse. The
report retains returned file paths, first relevant rank, backend,
completeness and partial failures, plus corpus commits and binary/manifest SHA-256
digests. It reports file-level recall at 1/5/10 and reciprocal rank at 10, and lists
every case whose first relevant file moved down or disappeared. Normal result
sections are included; this is a file-location metric, not symbol correctness.

An initial comparison using warmed Git-backed indexes timed out after 180 seconds
on the baseline's Git preselection for the linked-worktree query. That is an
operational limitation, not a ranking miss, and is excluded from the filesystem
metrics. Git-backed cold/warm statistics and unread-file behavior have separate
regression tests in `search_corpus_idf_test.go` and `search_corpus_idf_git_test.go`.

This is a small, developer-authored cohort of Go-heavy projects, not a held-out
general relevance benchmark. Missing targets remain misses rather than being
removed. Passing it does not establish improvements on every repository or
language. Single-query wall times include operational noise and are not a speed
comparison. These metrics do not establish Git-backed end-to-end latency.

The checked-in results are review evidence, not a CI replacement. The normal Go
suite also runs the offline retrieval regression cases in `search_eval_test.go`.

### Recorded comparison (2026-10-15)

`corpus-idf-results.json` records all 24 profile/query cases. The candidate improves
the first relevant file rank in three cases, with no regressions. MRR@10 changes from 0.6875 to 0.7465;
recall@1 from 14/24 to 16/24, recall@5 from 20/24 to 21/24, and recall@10 stays
21/24. The three misses remain in the aggregates. Production-source fingerprints
show that only `internal/sem/search.go` differs between the compared builds.

`git-preselection-probe.json` records the separate baseline Git timeout and its
corpus pin. It is excluded from these scoring aggregates, not counted as a pass.

The baseline production-source fingerprint matches core candidate commit
`5f9f6cfba223ceb64b8bcd404891df7fef818554`, merged into main as
`ba38a3e94e08cc9afaefeed3f7d01c6d0e8a572e`. The result file also records the
candidate search-source Git blob for reproduction independently of merge metadata.
