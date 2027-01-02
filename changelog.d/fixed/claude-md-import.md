`setup` no longer adds a block to a `CLAUDE.md` that imports `AGENTS.md`, and
removes one left by an earlier run. An import such as `@agents.md` now counts
when it opens the same file, so Claude no longer loads the guide twice.
