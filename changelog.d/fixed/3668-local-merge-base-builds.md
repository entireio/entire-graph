`mise run compare:merge-base` builds each Rust companion in private Cargo
directories so older working tree files can no longer hide changes. Concurrent
runs share only completed merge-base builds. The first run for each commit
rebuilds the baseline and ignores the old cache entry.
