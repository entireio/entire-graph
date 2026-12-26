Every command that takes `--relation` (`neighbors`, `edges`, `path`,
`relation-diff`, `snapshot-query`, `snapshot` and `symbols`) rejects an unknown
relation type with an error that lists the valid types, instead of answering
with an empty result; a value that names no type, such as `--relation ""`, is
an error too, where `edges`, `path` and `relation-diff` used to ignore it. Each
accepts a comma-separated or repeated list in any case and keeps the union:
`neighbors --relation CALLS,IMPORTS` used to return no relations at all.
`snapshot-query` also accepts any type the loaded snapshot carries.
