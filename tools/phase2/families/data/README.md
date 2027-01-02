# Data and document probes

Run from the project root with a matching host and companion, local protoc,
the existing phase 2 extras image and a local CUE image.

```sh
python3 -B tools/phase2/families/data/compare.py --bin-dir . \
  --image "$EXTRAS" --cue-image "$CUE" >data.ndjson
```

Each pair changes the selected names or bindings. The checks compare
top-level YAML keys after alias expansion, CUE field paths in a concrete
export, XML element names, Markdown heading ancestry, SQLite's view read
authorizations, HCL variable traversals and protocol buffer field types.
The XML probe only checks the inventory. Every row records two uncached
baseline digests and the routed digest in original order. Reference checks
are scoped separately. A changed digest alone does not certify a fix.

Seven additional cases cover a protobuf oneof, a nested query, a heading in
a block quote, a flow mapping, compact field declarations, prefixed elements,
and inline output blocks. The SQLite case uses a `*.sqlite.sql` filename to
identify the dialect. With a generic SQL filename, mixed-case quoted names
retain their standard case-sensitive treatment.

## SQL dialects

[sql_dialects.py](sql_dialects.py) records the output of the production route
and of `ENTIRE_GRAPH_NEXT=data` for SQL alone. It asserts nothing about
correctness. Run it before and after a change and compare the results. The
[baseline](../../../../rust/graph-core/src/next/notes/sql-dialects-baseline.md)
has the first recorded run.

```sh
mise run build
python3 -B tools/phase2/families/data/sql_dialects.py probes --bin-dir . > probes.txt
```

Each folder in [sql-dialects](sql-dialects) is one probe repository. The report
lists files, symbols, relations and failures per route, without timings or
paths. Both snapshots of a route must be byte-identical. The `qualified-*`
probes cover calls that name a schema. Keep a probe small and valid in its
dialect, and add a folder rather than editing one that a baseline records.

The cohort in [repos.sql.json](../../../../bench/repos.sql.json) is cloned by
`graph-bench` and never stored here.

```sh
go run ./cmd/graph-bench -manifest bench/repos.sql.json -lock bench/repos.sql.lock.json
python3 -B tools/phase2/families/data/sql_dialects.py repos --bin-dir . > repos.jsonl
python3 -B tools/phase2/families/data/sql_dialects.py table repos.jsonl
```

Use `--only` to select probes or repositories and `--runs` to change the
number of timed index runs, preferably an even one. The script's docstring defines each count, both
memory figures and the SQL file extensions. Test the counting with
`python3 -B -m unittest discover -s tools/phase2/families/data -p '*_test.py'`.
