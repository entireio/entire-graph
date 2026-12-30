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
