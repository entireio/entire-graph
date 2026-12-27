The `check` task runs the local Go tier alongside the existing builds,
formatting, vet, Rust checks and script tests. `check:full` keeps the
full Go suite and both supplemental CI steps. Separate tasks cover
search, repository access, caches, diff and risk, and robustness.
