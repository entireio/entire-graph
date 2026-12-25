# Changelog fragments

Each user-visible change adds one file here instead of editing
`CHANGELOG.md`. Every change adds a different file, so branches never edit the
same lines and merge without conflicts. A release assembles the files into
`CHANGELOG.md` and deletes them.

## Adding one

Create `changelog.d/<section>/<name>.md`:

- `<section>` is one of `removed`, `added`, `changed`, `deprecated`, `fixed`,
  `security` or `documentation`. It becomes the `### Removed`, `### Added`, …
  heading of the release.
- `<name>` is unique to the change. Start it with the trail or pull request
  number, for example `3657-changelog-fragments.md`. A release lists the
  fragments of a section in natural file-name order, ahead of any entries
  already written in `CHANGELOG.md`.
- The file holds the entry text without the leading `- `, wrapped as it
  should appear. Follow the rest of `CHANGELOG.md`: describe user-visible
  behavior. A blank line starts a new paragraph of the same entry. Headings
  are rejected.

```text
changelog.d/fixed/1234-impact-method-callers.md:

`impact` no longer says "no callers" for a method called only through an
interface.
```

`python3 scripts/changelog.py check` validates the fragments, and
`python3 scripts/changelog.py preview` prints the `[Unreleased]` section as the
next release will write it.

## The pull request check

The `changelog` workflow fails a pull request that:

- edits `CHANGELOG.md` other than by a release. A pull request labeled
  `changelog-edit` may correct an entry that was already released.
- changes shipped code (`cmd/`, `internal/`, `rust/`, `action/`, `hooks/`,
  `skills/`, `.claude-plugin/`, `action.yml`, `entire-plugin.yml` or `go.mod`,
  except tests and test data) without adding a fragment. When users see no
  difference, put a line `Changelog: none` in the pull request description,
  or label the pull request `no-changelog`.
- adds a malformed fragment, or deletes one outside a release.

## Releasing

`mise run changelog:release <version>` (for example `0.6.0`) moves the
fragments into `CHANGELOG.md` as `## [<version>] - <today>`, adds the compare
link and deletes the fragments. Commit the result in the release pull
request; the check accepts a `CHANGELOG.md` change that is exactly this
assembly. `--date YYYY-MM-DD` sets another date.
