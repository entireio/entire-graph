# Performance ledger

Keep/revert record for performance changes. Each row states what was measured
before and after, on which repository, and why the change was kept or reverted.
Raw records live in the graph-eval workspace (`results/perf.jsonl`), by label.

| idea | baseline → result | verdict | why |
| --- | --- | --- | --- |
| SQLite sidecar on by default, no-op repair checks store meta instead of loading the store twice (Task 3) | kernel `index` no-op: base (store off) 50.7 s, re-run same day 56.3 / 56.4 s; base-store 104.0 s → 57.7 / 57.5 / 58.0 s, peak RSS 42.0 GB → 15.9 GB. Kernel cold `index`: base 854 s, base-store 1073 s → 1150 s (+35% over base, 44.2 GB peak). orbweaver cold `index` 2.43 s → 3.12 s, no-op 1.02 s → 1.19 s, cold `def --head` 2.39 s (store off) → 2.80 s | keep | No-op is within noise of base and no longer pays the second full decode base-store paid. The cold-index increase is the sidecar build, accepted as the cost of the focused lookup reads (measured in Task 5). |
| Lookup verbs (neighbors, def, impact, explain) answer from a focused sidecar subgraph; an exact miss reloads the full snapshot for the fuzzy ladder; impact's callee and type hops are terminal, so only callers are walked a second hop (Task 5) | kernel `--head` lookups (perf_run targets), base / base-store → w1: `neighbors` 53.4 s, 43.1 GB / 54.0 s, 16.3 GB → 1.14 s, 164 MB; `def` 54.5 s, 46.0 GB / 57.7 s, 18.1 GB → 1.02 s, 158 MB; `impact` 55.2 s, 44.3 GB / 56.4 s, 18.6 GB → 1.15 s, 167 MB. The w1 figures were measured on the final tree, with the entry stamp (row below) included; without it, each focused kernel lookup costs about 0.3 s more (1.4-1.5 s, see the hub table, build v1). orbweaver: `neighbors` 0.84 / 0.77 → 0.74 s, `def` 0.85 / 0.84 → 0.71 s, `impact` 0.79 / 0.85 → 0.73 s. Kernel hubs (table below): `kmalloc`, `file_operations`, `spin_lock` 1.4-1.6 s, 149-175 MB in build v1 (no stamp); the largest retained graph, `impact` on struct `dev` (112k type consumers), 7.5-7.8 s, 986-1059 MB in v1 (second hop from every hop-1 endpoint) → 4.7 s, 604 MB in the final build (terminal hops and stamp). Kernel cold `index` 1147 s (Task 3: 1150 s) | keep | Output is byte-identical to base and base-store on both repos (latency masked), and the equivalence guard (14,398 lookups, store on vs off) passes. Lookups drop from about 55 s and 16-46 GB to about 1 s and under 200 MB. |
| Stat-validated entry digest: the sidecar records the gz entry's size and modification time (ns) beside its digest (meta `entry_stamp`), and a focused lookup takes the recorded digest when both still match instead of hashing the entry (Task 5) | kernel `neighbors --depth 2` on `kmalloc`, `file_operations`, `spin_lock`, three alternating runs each, same sidecar: hashing 1.38-1.44 s (median 1.39 s) → stamp 1.07-1.11 s (median 1.09 s), -0.30 s (-22%). CPU profile before: the hash was 0.28-0.31 s of a 1.43-1.46 s lookup. Cost: one more hash per sidecar write (0.3 s on the kernel, against a 7-8 min sidecar build) | keep | The hash was a fifth of every focused kernel lookup. It is an integrity cache, not a security boundary: every writer renames a fresh file over the entry (new mtime), same-key bytes are deterministic, and `index --force` rewrites both files. The stamp is written only when the entry's bytes hash to the recorded digest and its stamp held across that read; any mismatch hashes as before. No sidecar version bump: the meta key is optional and a sidecar without it is hashed. |
| Full-sidecar read (warm `query --head`, a lookup's fallback) takes the recorded digest when the gz entry's stamp still matches, as the focused read does, and opens the sidecar once (Task 9g #4, 2abd0f26) | orbweaver, `perf_run.py ... orbweaver store`, `index-cold` once per build, then warm `query` seven rounds alternating builds: base 4235d78f 2.836-2.894 s (median 2.858 s) → 9g 2.833-2.922 s (median 2.853 s), output identical apart from the latency line. The orbweaver entry is 784 KB, so the skipped hash is a few milliseconds. Kernel, by arithmetic rather than a run: the skipped hash is 0.28-0.31 s (stamp row above) of a 54-57 s full-sidecar read (Task 3/Task 5 base-store rows), about 0.5 %, inside that read's own run-to-run spread | revert (381c36a6 in the benchmark series, 5bb182b8 in this PR) | Neutral on both repositories, and no separate justification. The full read hashes the entry again; the focused read keeps its stamp trust. `TestFullLoadNeverServesTheSidecarOfAChangedEntry` stays: it asserts at the public boundary that a sidecar whose entry changed is never served. |
| Focused lookups narrow their starting set by `--file`/`--kind` (neighbors and impact), with exact resolution's own comparisons; ID matches are never filtered (Task 9g #2) | store mode, `index-cold` once per build (kernel base 1048.6 s / 44.8 GB, 9g 1047.5 s / 43.6 GB; orbweaver 2.62 / 2.54 s), then `impact --head --max-context-bytes 4096 --symbol X --file F`, rounds alternating base 4235d78f / 9g after the #4 revert. Kernel, 7 rounds each: `init --file drivers/gpu/nova-core/gsp.rs` (619 definitions) 1.128-1.201 s (median 1.192 s), 178-188 MB → 1.053-1.122 s (median 1.084 s), 138-169 MB, -0.108 s (-9 %); `complete --file drivers/md/dm-thin.c` (157 definitions, one with 2,082 callers) 1.170-1.210 s (median 1.184 s), 157-189 MB → 1.053-1.146 s (median 1.077 s), 143-176 MB, -0.107 s (-9 %). orbweaver, 9 rounds: `run --file lib/sim/src/tests.rs` (22 definitions) 0.710-0.728 s (median 0.714 s) → 0.702-0.721 s (median 0.715 s). The 9g build traced `index load focused` for all three. Output identical apart from the latency line | keep | On the kernel both lookups gain about 0.11 s, more than either build's spread (0.04-0.09 s), and the ranges do not overlap; the gain is in the index phase (913 → 829 ms and 953 → 868 ms in the lookups' own telemetry). Neutral on orbweaver, where the other definitions have few callers. Equivalence holds by construction and through the guard: the FULL guard (16,455 lookups per pass) passes with the trace asserting the focused load. |
| Take the sidecar's entry stamp around the verify or repair hash instead of re-reading the entry for it (CR-P2, entire review d83769fd #1) | Not built: the saving is one entry hash, 0.28-0.31 s on the kernel (stamp row above), on `index` (a third hash after `writeDigest` and the verify read) and repair (a second after `entry.digest()`). Kernel cold `index --head --profile full` noise band, from the combined branch's ledger (`perf/kernel-scale` 6102b4bf, "Noise band for the store-native index M1 gates"): three runs, 1070.1-1146.7 s wall (band 76.6 s); two of them with CPU recorded, 4111.3-4229.6 s process-tree CPU (band 118.3 s) | closed | The saving is about 0.4 % of the wall band and 0.3 % of the CPU band, so no run could keep it under the rule that a change must beat the baseline by more than the band. The cold-lookup path (`writeSearchSnapshotAndStore`) would keep its hash regardless: its digest comes from the write stream, not a file read. Changing the stamp's safety argument (`searchStoreEntryStamp`) is not worth it for that. |
| `entire graph statusline` render: stats collector in-process, figures cached under `<cache>/statusline/`, indexed state from `sem.HeadIndexed` (stats only) (Task 9) | Windows, the largest transcript under `~/.claude/projects/O---web-omnith/` (16.7 MB plus 37 subagent transcripts, copied; 15 lookups), repo entire-graph, 20 runs each, wall time of the whole process: cold cache p50 757 ms / p95 908 ms; miss after an append (figures and the main file's stats memo miss, subagents hit) p50 512 ms / p95 524 ms; warm hit p50 409 ms / p95 420 ms. In-process breakdown of one warm hit, re-measured in Task 9b with timers in a scratch build (20 runs, medians; the transcript had grown to 18.2 MB plus 45 subagent transcripts, and the hit was 528 ms that day): git metadata validation 266 ms, HEAD read 36 ms, `HeadIndexed` 112 ms (HEAD again 33 ms, remote URLs 27 ms, `--show-prefix` 26 ms and 25 ms, once for each profile's entry key, policy capture under 1 ms), transcript listing 93 ms, process start about 20 ms. Re-parsing the main transcript (about 110 ms) happens only on a miss. Task 9's first breakdown counted it in a hit, which is why its items summed to more than 409 ms | keep, over budget | p50 is above Claude Code's 300 ms debounce in every case, including a hit. Parsing is the smaller share: a hit already costs 409 ms, and nearly all of a hit is fixed (the git metadata validation, five git subprocesses and the transcript listing). Follow-ups: incremental (append-offset) transcript parsing as the brief asks, and before that the fixed cost, chiefly the per-process metadata validation and the second HEAD resolution `HeadIndexed` repeats. No background refresher. |
| Status line warm render without git: a key read from `.git` (HEAD, the loose ref or its packed-refs lines, config), `.graphignore`, the max-files cap, the repo and cache paths and the binary keys a record of HEAD's tree and the `sem.HeadIndexEntries` entries under `<cache>/statusline/git-*.json`; on a key hit the render skips the metadata validation and every git call, and only stats the entries. Linked worktrees, submodules, a `.git` link or commondir, symbolic-ref chains, config includes, `worktreeConfig` and `refStorage` take the full path (Task 9b) | Windows, the Task 9 transcript copied again (now 18.2 MB plus 45 subagent transcripts, 15 lookups), repo entire-graph, 20 runs each, whole-process wall time, two runs per build on the same day. Task 9 build → this build: warm hit p50 535 / 531 ms → 124 / 121 ms (p95 541 / 544 → 132 / 125 ms); append miss p50 645 / 643 ms → 235 / 236 ms (p95 661 / 662 → 248 / 246 ms); git-key miss with the figures hit (a different `ENTIRE_GRAPH_MAX_FILES` each run) p50 532 / 531 ms → 541 / 539 ms (p95 547 / 547 → 548 / 552 ms); cold p50 914 / 919 ms → 925 / 930 ms (p95 932 / 1019 → 1052 / 1045 ms). What a hit still pays: process start about 20 ms and the transcript listing about 93 ms | keep | Gate: warm hit ≤ 150 ms (124 / 121 ms), append miss ≤ 300 ms (235 / 236 ms), git-key miss no worse than Task 9's hit plus noise. The Task 9 build's hit measured 531-535 ms that day, not the 409 ms recorded in Task 9, and the git-key miss is +6 ms mean (range +2 to +10 ms) over the same-day Task 9 hit: one key read and one record write. A hit and an append miss are now under Claude Code's 300 ms debounce. A commit, a remote change or a policy edit still pays the full path once. Next fixed cost: the transcript listing (EvalSymlinks per file). |
| Stale-aware status line: on a git-key miss `sem.HeadIndexEntries` also walks HEAD's first parents once (`git log --first-parent -n 6`) and returns each ancestor's entries, kept in the git record (`statusline-git-v2`, key also hashes `.git/shallow`); every render, hits included, stats HEAD's entries and then each ancestor's, running no git. Line 1 drops `✓ indexed`, the lookup count and `net n/a` (Task 9c) | Windows, this session's transcript frozen (21.7 MB plus 52 subagent transcripts, 18 lookups), repo entire-graph with no index in the temp cache (so all 5 ancestors are derived and stat'ed, the worst case), script `latency9c.py` (Task 9b's, unchanged), 20 runs each, two rounds per build on the same day, alternating. Task 9b build (base c07102a7) → this build: warm hit p50 173 / 172 ms → 162 / 162 ms (p95 185 / 208 → 176 / 174 ms); git-key miss with the figures hit p50 812 / 778 ms → 841 / 779 ms (p95 1075 / 826 → 915 / 866 ms); append miss p50 312 / 317 ms → 321 / 361 ms; cold p50 1342 / 1302 ms → 1331 / 1403 ms | keep | Gates: warm hit within Task 9b's result plus noise (a hit adds only the ancestor stats: 162 ms against the same-day 172-173 ms); git-key miss at most 10% over Task 9b's (+3.6% and +0.1% per round, mean +1.9%). All absolute figures sit above Task 9b's (121-124 ms hit, 537-541 ms miss) because the transcript has grown from 18.2 MB with 45 subagents and the host was busier; the same-day base build moved with them. |
| Status line shows the indexed graph's size: every complete entry writer leaves `<key>.counts.json` (symbols and relations) beside the entry, `index` rewrites it on a hit when missing or different, and every render with HEAD indexed reads it for HEAD's first existing entry (full before fast) through `sem.IndexEntryCounts`, one bounded read and no git (Task 9e) | Windows, Task 9c's frozen transcript (21.7 MB plus 52 subagent transcripts), repo entire-graph, script `latency9e.py` (Task 9c's cases unchanged, plus `hitidx`: a warm hit on a cache holding that build's own `index --profile full` of HEAD, 17,305 symbols / 86,261 relations, the only case that reads the counts file), 20 runs each, two rounds per build on the same day, alternating. Task 9c build (c931254b) → this build: warm hit, no index, p50 279 / 245 ms → 282 / 257 ms (p95 316 / 309 → 315 / 298 ms); warm hit, HEAD indexed, p50 276 / 243 ms → 291 / 246 ms (p95 318 / 283 → 324 / 292 ms); git-key miss with the figures hit p50 1255 / 1181 ms → 1203 / 1337 ms; append miss p50 523 / 471 ms → 464 / 572 ms; cold p50 2159 / 1971 ms → 2036 / 1964 ms | keep | Gate: warm hit within Task 9c's result plus noise, measured against the same-day c931254b build. The indexed hit, which adds the counts read, is +15 and +3 ms per round, inside the base build's own 33-34 ms swing between rounds; the unindexed hit, which reads nothing new, moved by the same +3 to +12 ms. The host was much busier than for Task 9c: both builds' hits sit at 243-291 ms, not 162 ms, and every case moved with them. |
| Status line resumes the transcript parse after an append: a checkpoint of the stats scanner at the last complete line, under `<cache>/statusline/resume-*.json`, verified by the SHA-256 of every byte before it, so a render parses only the appended lines; a rewritten or truncated transcript, or one under 1 MiB, is parsed in full (Task S1) | `BenchmarkStatuslineAppendRender` (about 50 MB, one appended query and result per render, 20 renders, 5 counts, median): 1564 ms/op → 194 ms/op. Whole process, Windows, 34.3 MB plus 114 subagent transcripts, `measure-s1.sh`, 20 runs, two rounds, before then after: append miss p50 865 (spread 52) / 861 (spread 32) ms → 745 / 745 ms | keep | Gate: benchmark median at most a third of the baseline, and in both rounds the whole-process append-miss p50 lower than the round's before p50 by more than the before run's spread. What remains on a miss: the prefix hash (one sequential read), the memo rewrite, the covered-file stats, and the decode and re-encode of the whole checkpoint, which grows with the transcript's calls (O(calls), about 1.2% of its size: 420 KB at 34 MB). Checkpoints are removed only by the status line cache sweep (Task S7). |

### Task 5: kernel hub closure sizes (Step 2b)

Focused lookups on the Linux kernel v5 sidecar, one run each, wall time /
peak tree RSS (MiB, `measure.py`) / relations retained in the focused
snapshot. Build v1 is the verb wiring alone: every lookup hashes the gz
entry, and impact's second hop expands from every hop-1 endpoint. Build final
is both Task 5 commits: impact's callee and type hops are terminal, and the
entry stamp replaces the hash. `kmalloc`, `spin_lock` and `file_operations`
are ambiguous (7, 17 and 2 definitions), so their answer is the definition
list; adding `--file` loads the same closure (1.44-1.51 s in v1). The other
hubs are `--file`-disambiguated: the most-called function (`pr_err`, 11k
callers), a 6.8k-caller allocator (`devm_kzalloc`), and the structs with the
most type consumers (`device` 62k, `dev` 112k). `impact` runs at its default
`--depth 2`; `neighbors` runs `--depth 2` in both directions.

| lookup | v1 | final |
| --- | --- | --- |
| `impact kmalloc` | 1.59 s / 149 / 62 | 1.08 s / 164 / 59 |
| `neighbors kmalloc` | 1.50 s / 158 / 6 | 1.07 s / 162 / 6 |
| `impact file_operations` | 1.52 s / 175 / 49 | 1.09 s / 163 / 4 |
| `neighbors file_operations` | 1.55 s / 175 / 0 | 1.08 s / 169 / 0 |
| `impact spin_lock` | 1.51 s / 150 / 33 | 1.11 s / 160 / 29 |
| `neighbors spin_lock` | 1.52 s / 161 / 9 | 1.09 s / 161 / 9 |
| `impact devm_kzalloc` | 4.60 s / 550 / 11,281 | 3.69 s / 549 / 11,124 |
| `neighbors devm_kzalloc` | 1.70 s / 191 / 6,825 | 1.32 s / 181 / 6,825 |
| `impact pr_err` | 7.99 s / 926 / 40,999 | 7.39 s / 908 / 33,140 |
| `neighbors pr_err` | 1.93 s / 178 / 11,148 | 1.43 s / 192 / 11,148 |
| `impact device` | 5.09 s / 585 / 165,448 | 2.81 s / 348 / 62,782 |
| `neighbors device` | 1.69 s / 171 / 22 | 1.25 s / 164 / 22 |
| `impact dev` | 7.84 s / 986 / 285,447 (rerun 7.51 s / 1059) | 4.67 s / 604 / 112,640 |
| `neighbors dev` | 1.96 s / 168 / 37 | 1.53 s / 165 / 37 |

`impact dev` over 1 GiB in v1 is what narrowed impact to terminal callee and
type hops. Of `impact pr_err`'s 7.4 s, 4.9 s is the call-site source reads
for its callers, which the full load does too.

### Go search and indexing on the combined branch

Compared the Go changes to `a19c58ef` using the same clean Entire Graph tree
on macOS arm64 with Go 1.27.0. The full graph contained 1,171 files, 18,472
symbols and 90,914 relations. Each round used separate empty Graph caches,
then queried each binary's own store. The table gives medians from three
rounds, alternating build order. The worktree case includes four additional
pairs because its first three wall times overlapped.

| Operation | Wall seconds | CPU seconds | Peak RSS MiB |
| --- | ---: | ---: | ---: |
| Cold full index | 14.69 → 13.56 | 32.36 → 28.84 | 315 → 294 |
| Warm broad query, 823 files | 3.96 → 2.92 | 7.94 → 4.81 | 369 → 179 |
| Warm identifier query, 237 files | 2.13 → 2.00 | 3.95 → 3.06 | 398 → 116 |
| Warm deep query, 24 files | 5.01 → 4.78 | 5.35 → 5.08 | 186 → 61 |
| Warm miss | 0.90 → 0.61 | 1.27 → 0.84 | 144 → 31 |
| Fast worktree query, 384 files | 8.00 → 7.69 | 16.65 → 15.74 | 234 → 234 |

Use `index --head --profile full`, then `query --head --profile full --format json
--max-context-bytes 4096` with `shared cache checkout symbol identity mismatch`,
`reparseJSXBareAmpersands`, `UI statusline` (add `--deep --max-indexed-files 24`),
and `unfindablezzxwqgc2012notinthistree`. The worktree case omits `--head` and
uses `--profile fast` with `where does Go HTTP route registration happen`.

CPU is user plus system time from macOS `/usr/bin/time -lp`. Its RSS high
water can reflect a Git subprocess. Direct process sampling showed that
an exact literal search could make Git inflate ignored generated parsers.
Excluding confirmed ignores before grep cut that subprocess from 351 to
23 MiB on the identifier query. The output filter still enforces the ignore
policy. The new SQLite file-path index cost 784 KiB on the full store.

Selective reads, shared records and streamed signature edges reduced peak
memory most on warm searches. The worktree path still builds a fresh graph.
Small timing differences fall within run-to-run variation on this machine.
The three NDJSON snapshots and compressed cache entries were byte-identical.
All 29 CLI comparisons and 78 mixed-source comparisons matched after
excluding latency fields.

## Historical Rust experiments

The first standalone prototype supported only a subset of languages or
a projection exported by Go. Its output was too limited for a direct
comparison with the full provider.

A separate mixed Go and Rust build matched Go's fast-profile NDJSON byte
for byte on Linux 6.12, Angular 19 and Kubernetes 1.32. CPU time fell in
each sample, but peak RSS rose by 7.4%, 4.3% and 2.9% respectively. Each
tree had one timed pair on a shared 24 GiB arm64 Mac. These results
apply only to that mixed build. The [default Rust engine](rust-engine.md) runs
a separate companion process. Commit `7a558648` preserves the original
experiments and their measurements.
