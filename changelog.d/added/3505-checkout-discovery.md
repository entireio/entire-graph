Index initialized submodules at their pinned commits with `--submodules`
and named nested checkouts at their committed HEAD with `--nested-repo`.
Both selections support local Git configuration. Worktree views reject
named checkouts that overlap staged paths. In a plain workspace, use
`--nested-repo` to select sibling clones for a worktree view. Snapshots
identify the selected commits and report skipped submodules and unselected
sibling clones. Ancestor ignore rules apply to selected clones. Reopening
one file keeps excluded siblings private. Committed answers warn when a
child file differs from its selected commit. The core revision bumps
because shared file discovery and snapshot metadata have changed, so
existing indexes rebuild once.
