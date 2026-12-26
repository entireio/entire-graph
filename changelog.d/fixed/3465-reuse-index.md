`query --head` uses a matching index to find and rank text without
scanning every source blob. `edges`, `symbols` and NDJSON `snapshot`
reuse the same index and report cache hits with `--progress`. The first
index build writes a new search cache with private compressed text.
