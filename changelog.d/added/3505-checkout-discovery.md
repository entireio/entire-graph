Index initialized submodules at their pinned commits with `--submodules`
and named nested checkouts at their committed HEAD with `--nested-repo`.
Both selections also support local Git configuration. Snapshots identify
the selected commits and report skipped submodules. The core revision
bumps because shared file discovery and snapshot metadata have changed,
so existing indexes rebuild once.
