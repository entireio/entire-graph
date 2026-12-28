Set `ENTIRE_GRAPH_MAX_PARSE_BYTES` to raise or lower the 4 MiB per-file
parser limit for graph snapshots, indexes and lookups. Each limit uses
a separate cache so changing it takes effect on the same checkout.
