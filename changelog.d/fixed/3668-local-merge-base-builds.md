`mise run compare:merge-base` builds each Rust companion in private Cargo
directories so older working tree files can no longer hide changes. Each
checkout reuses its compiled dependencies. Concurrent runs share completed
merge-base builds and ignore entries from the old cache.
