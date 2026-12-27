`query --head` uses a matching index to find and rank text without
scanning every source blob. Bounded agent answers skip omitted callers
when masking source and checking for working-tree edits.
`edges`, `symbols` and NDJSON `snapshot` reuse the same index and report
cache hits with `--progress`. The first index build writes a new private
search cache. It masks credential values before filtering and compressing
the source text.
