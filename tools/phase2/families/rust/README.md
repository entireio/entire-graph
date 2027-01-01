# Rust direct calls on a local crate

This offline checker reads saved compiler dumps and Graph NDJSON. It never
compiles project code. It has been exercised with rustc 1.100.1 on two local
library crates. The compiler's internal dump format can change.

Use a source tree matching both dumps and both routes. For a standalone
library, use identical rustc flags for both dumps, including the crate name,
edition, features and target. The compiler switches are `-Zunpretty=hir-tree`
and `-Zunpretty=thir-flat`. Capture two fresh full worktree snapshots with
`ENTIRE_GRAPH_NEXT=off`, then one with `ENTIRE_GRAPH_NEXT=all`. Use
`--no-cache --workers 1 --format ndjson` for all three.

```sh
python3 -B tools/phase2/families/rust/compare.py \
  --source "$CRATE" --hir hir-tree.txt --thir thir-flat.txt \
  --old old.ndjson --repeat repeat.ndjson --next all.ndjson > report.json
```

The checker verifies repeatability, Rust source hashes and single declaration
matches using file, start line, end line and name. The compiler dumps must
refer to paths relative to the supplied crate root. Generate the dumps from
the same inputs as the snapshots. The compiler text alone does not attest
to the source hashes.

The reference counts distinct local direct FnDef pairs. A closure is charged to
its nearest enclosing named function. Recursion and generated declarations
are excluded. Unmatched active targets remain in the reference denominator.
The report lists unmatched declarations, excluded occurrences, out-of-scope
target counts, extra predictions and missed pairs. Pair endpoints index the
functions object by compiler ID. The static subset scores free functions and
inherent methods. The all-target subset additionally scores trait declarations
and implementations, which are distinct even when a particular runtime
instantiation could select the implementation. Neither projection measures
indirect dispatch.
