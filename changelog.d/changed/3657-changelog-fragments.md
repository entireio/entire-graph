Changelog entries are one file per change under `changelog.d/`, so pull
requests no longer conflict on `CHANGELOG.md`. A release assembles them with
`mise run changelog:release <version>`, and the `changelog` pull request
check rejects direct edits and shipped changes without an entry.
