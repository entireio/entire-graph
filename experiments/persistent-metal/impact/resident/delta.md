# Patching a resident session from two source revisions

[delta.py](delta.py) translates two local Rust snapshots into a signed multiset of typed edge changes. It validates the projection against the complete edited snapshot before writing the patch. This is an offline bridge. It pays for two snapshots and reading them, so a small device update time alone does not imply fast source indexing.

## Use

Work in this directory. Pass two completed [project.sh](project.sh) directories, each containing `graph.ndjson`, `graph.idx` and `ready`. Alternatively pass the two NDJSON paths directly. Explicit `--base-index` and `--new-index` arguments associate them with their numeric projections. The original and edited snapshots must describe the same repository with identical schema, identity revision, provider and profile.

```sh
python3 delta.py --base "$OLD" --new "$NEW" --output edit.delta --manifest mapping.json
```

The first line of the default patch is the required union node count. Remaining lines hold the source ordinal, target ordinal, one-hot type bit and signed multiplicity. The optional manifest records newly assigned IDs, removed IDs, type bits, trees and counts. A JSON summary goes to stderr. Use fresh output paths.

A fresh [CPU or Metal session](incremental.md) starts at generation zero. The following command also applies the patch to a temporary session and compares **all changed incoming and outgoing neighbor lists** with the edited snapshot, including repeated keys. Use the session executable compiled as described in the session guide.

```sh
ENTIRE_GRAPH_GPU=metal python3 delta.py --base "$OLD" --new "$NEW" \
  --session /tmp/graph-metal --generation 0 --output request.txt
```

`--generation N` emits the resident protocol's `apply N K` header followed by K edit rows. Only submit it to a generation containing the specified base graph and exactly its ordinal and type assignments. Later snapshots can renumber IDs, so a sequence of independently computed pairwise patches cannot safely be concatenated. The optional validation session always starts fresh at generation zero. To keep the new generation alive for interactive queries, reserve the reported union size and feed the default output from the first example to a persistent session.

```sh
{
  printf 'apply 0 %s\n' "$(( $(wc -l < edit.delta) - 1 ))"
  tail -n +2 edit.delta
  cat
} | bash session.sh "$OLD/graph.idx" "$(head -n 1 edit.delta)"
```

## Correctness and limits

* IDs are exact stable strings, including forward references. The script preserves base ordinals, reuses matching IDs and appends new IDs. A removed node loses every incident edge. Its slot stays reserved and isolated in the fixed-size session. Counts with both thresholds zero therefore include tombstones. Subtract the manifest's `removed_nodes` to get the edited node count. The host should consult `removed` before displaying individual nodes.
* Base relation types keep their original bits. New types append after all base types. Local ordering in the edited snapshot may differ. Parallel instances and self loops retain their multiplicities. Relation evidence, text and metadata still belong to the host snapshot.
* With indexes supplied, the script checks both local mappings, every node offset, each relation's ordinal, endpoints, mask, offset and the snapshot lengths. The separate high words for files of at least 4 GiB follow [pack_snapshot.py](pack_snapshot.py). An index alone lacks stable ID strings.
* Sorted runs of 262,144 packed keys spill to a temporary directory. A merge computes changes. A separate ordered replay verifies every key and count, including deletions. Memory scales with unique ID strings and ordinal tables, plus bounded edge runs. Optional session checking additionally stores neighbors of touched rows. Large changes over the resident session's 131,072-key limit require a new base. The usual 27-bit node IDs, 32 type bits and session edge limits apply.

## Evidence

The bridge regenerated the three checked-in [fast-profile source edit patches](edits/) byte-for-byte from their actual before/after NDJSON and independently packed indexes. Each edit introduced one node and two typed edges. The Kubernetes scratch checkout used a different repository key. A temporary edited snapshot copy restored the original `local/kubernetes` namespace before validation. The CLI rejects mismatched repository keys. Linux validation and replay took 86.83 seconds and 612,958,208 bytes peak RSS for the two snapshots on this Intel Mac, excluding snapshot generation, packing and session execution.

[Tests](test_delta.py) cover reordered IDs and types, forward references, isolated deletions, duplicate keys, loops, empty inputs, mismatched headers, invalid index records, high offset words and ready-directory generation requests. Set `GRAPH_TEST_SESSION` to verify the reconstructed changed rows against an executable.

```sh
ENTIRE_GRAPH_GPU=cpu GRAPH_TEST_SESSION=/tmp/graph-metal python3 -B -m unittest test_delta.py
ENTIRE_GRAPH_GPU=metal GRAPH_TEST_SESSION=/tmp/graph-metal python3 -B -m unittest test_delta.py
```

## Stream an edit through Rust

The optional [resident_delta example](../../../../rust/graph-core/examples/resident_delta.rs) emits the same patch format as `delta.py`. It reads the old snapshot first and consumes the new Rust stream on stdin, so the comparison process can start alongside the companion. Run the following from the checkout root with the usual Rust build environment, including `TREE_SITTER_DIR`. Use the same repository identity, profile and provider as the base. Keep the pipe exit status and apply a patch only when the entire pipeline succeeds.

```sh
set -o pipefail
cd rust/graph-core
cargo build --example resident_delta --release --locked --offline
ENTIRE_GRAPH_NEXT=all target/release/standalone-graph --profile fast "$EDITED_REPO" |
  target/release/examples/resident_delta "$BASE/graph.ndjson" > edit.delta
```

A prebuilt edited snapshot can be substituted by redirecting stdin from its NDJSON file. The sidecar retains complete ID strings and compares them exactly, including forward references. It keeps one dictionary for both inputs and two vectors of packed 64-bit edge keys. Sorting and merging these keys preserves type, multiplicity and direction. The two graphs' text and metadata are consumed a line at a time. The process holds memory proportional to the unique ID bytes and both edge counts. A producer may block while the base is being consumed. This mode reads every record and recomputes the multiset difference on every launch. It does not inspect companion indexes, produce a mapping manifest, update the host metadata store or manage a live session. Use the Python checker for independent index validation and whole-graph replay.

One serial release run on the Xeon W-3245 at reduced scheduling priority read both prebuilt fast-profile inputs. Wall time includes reading, parsing, sorting, comparison and writing the patch. There was no concurrent snapshot generation in this measurement. Peak RSS is the maximum resident set reported by macOS `/usr/bin/time -l`, in decimal megabytes.

| Edited tree | Wall s | Peak RSS MB | Compared with checked-in patch |
|---|---:|---:|---|
| Angular 19 | 0.54 | 22.61 | byte-identical |
| Kubernetes 1.32 | 2.25 | 75.56 | byte-identical |
| Linux 6.12 | 12.47 | 411.36 | byte-identical |

The Python Linux run above also independently checked both packed indexes and replayed the complete patch. Its additional checks account for some of the elapsed difference. For the Rust sidecar, 24 generated multiset comparisons with a separate Python counter included reordered IDs, escaped strings, 32 relation types, forward references, duplicate keys and self loops. Eight edge and rejection cases covered empty streams with valid framing, isolated removals, duplicate IDs, unknown endpoints, excessive relation types, missing summaries, incompatible repository keys and trailing records. Invalid input produced no patch bytes.

To compare a particular revision pair independently, from this directory run both generators on the same two NDJSON files. Add `--base-index` and `--new-index` to validate companion files as well.

```sh
python3 delta.py --base "$ORIGINAL" --new "$EDITED" --output reference.delta
../../../../rust/graph-core/target/release/examples/resident_delta "$ORIGINAL" < "$EDITED" > candidate.delta
cmp reference.delta candidate.delta
```

## Reuse the packed projections

For repeated comparisons, opt in to saving the exact ID dictionary during ingestion. Build the three Rust targets described in [the pipeline guide](../../PIPELINE.md). Use fresh paths and committed trees with matching repository keys.

```sh
export GRAPH_KEEP_KEYS=1
bash project.sh build /path/to/original "$OLD" fast
bash project.sh build /path/to/edited "$NEW" fast
../../../../rust/graph-core/target/release/examples/resident_delta --indexed "$OLD" "$NEW" > edit.delta
```

The optional second output of `resident_index graph.idx graph.keys` contains the standalone header, the ordered relation-type table, sorted pairs of exact ID and first-use ordinal, and a binary checksum covering the dictionary and numeric index. It contains private repository data. Keep the together-produced files immutable. The checksum detects accidental mixing or corruption of the two projection files. It cannot authenticate an untrusted snapshot.

The [indexed reader](../../../../rust/graph-core/examples/resident/indexed.rs) verifies the inputs, merges the sorted dictionaries, assigns additions in edited first-use order and remaps type bits and node IDs. It keeps two current key strings, a compact ordinal translation and the packed edge keys. It never reads the NDJSON. An initial hash-table version needed 442 MB to translate Linux, so the implementation trades sorting and extra disk space at ingest for a bounded streaming merge.

Single release measurements on the same fast-profile snapshot pairs, with separate reduced-priority processes. The indexed column includes checksum verification, remapping, sorting, differencing and writing the patch. Both columns exclude snapshot generation. The indexed column also excludes the one-time dictionary build. Other work was running on the machine. Values are approximate.

| Repository | NDJSON s | Indexed s | NDJSON peak MB | Indexed peak MB | Added disk MB per base |
|---|---:|---:|---:|---:|---:|
| Angular | 0.54 | 0.17 | 22.61 | 5.18 | 10.35 |
| Kubernetes | 2.25 | 0.60 | 75.56 | 14.98 | 36.25 |
| Linux | 12.47 | 3.27 | 411.36 | 66.36 | 198.34 |

Both indexes per repository matched the earlier numeric projections byte for byte. Every patch matched [the original edit fixtures](edits/). Run `python3 -B test_resident_delta.py -v` with both examples built to exercise both input paths against an independent counter and to check rejection of damaged files. When a producer already knows the affected edges, [the stable ID session](stable.md) bypasses whole-graph comparison.
