# Editing and querying by stable ID

[stable.py](stable.py) wraps the [numeric session](incremental.md) for a producer that already knows the changed typed edges. It uses the optional [key dictionary](delta.md#reuse-the-packed-projections). Build the session once, set `GRAPH_SESSION` to the absolute executable path and run from this directory. Without this setting the wrapper compiles the session on launch.

For example, on the Linux 6.12 fast snapshot, reserve one additional ID and publish the definition of a new function.

```sh
export GRAPH_KEEP_KEYS=1 ENTIRE_GRAPH_GPU=auto
bash project.sh build /path/to/linux /path/to/linux-fast fast
python3 -B stable.py /path/to/linux-fast --reserve 1 <<'JSON'
{"op":"apply","generation":0,"changes":[{"from_id":"gh/torvalds/linux:file:kernel/fork.c","to_id":"gh/torvalds/linux:C:kernel/fork.c:function:graph_task_label","type":"DEFINES","delta":1}]}
{"op":"neighbors","generation":1,"id":"gh/torvalds/linux:C:kernel/fork.c:function:graph_task_label","direction":"in","type":"DEFINES"}
JSON
```

The initial JSON response identifies the backend and generation. Submit one JSON object per line. The optional neighbor type selects one relation. Omitting it selects all types. Repeated edges produce repeated results. Use a negative integer delta to delete an occurrence. The adapter resolves IDs by binary search in the sorted key file and reads the original IDs through per-node record offsets. It checks the numeric projection and dictionary at startup and assumes trusted immutable local input. Each of the two lookup caches holds at most 4,096 entries.

New names and type bits become visible only after a successful update. A rejected update leaves the generation and remaining capacity intact. Added IDs retain their assigned slot even when reversed. Neither query results nor incoming edits contain source evidence or symbol bodies. Original records on disk remain immutable. This adapter does not monitor files, infer which dependents need relinking or persist session state. A lost session requires replay.

## Edit through first answer

Each [fixture](edits/) adds one definition and one import to a real source file. The [test](test_stable.py) submits both edges by stable ID, then requests incoming definitions of the new symbol. Wall time includes two JSON round trips, ID translation, device synchronization where applicable and returning the original file ID. The process and base graph are already open. The fixture already supplies the changed edges. Each test also checks the import, reverses both changes and verifies both rows. A rejected deletion and stale generation precede the valid requests.

[Measurements](stable.jsonl) in milliseconds on the Xeon W-3245 and Radeon Pro W5700X. The first measured cycle includes uncached lookups of the added definition's source. The warm median covers the next 20 cycles. These small requests favor the CPU. GPU-resident updates avoid having to read back or rebuild a large resident graph for subsequent GPU work.

| Repository | First CPU | First Metal | Warm CPU | Warm Metal |
|---|---:|---:|---:|---:|
| Angular | 0.400 | 0.657 | 0.122 | 0.588 |
| Kubernetes | 0.284 | 0.533 | 0.133 | 0.506 |
| Linux | 0.374 | 0.979 | 0.153 | 0.559 |

Run `python3 -B test_stable.py /tmp/graph-metal ANGULAR_DIR KUBERNETES_DIR LINUX_DIR` using the three fast-profile base snapshot directories with keys and the same repository identities. This comparison explicitly requires a Metal device.
