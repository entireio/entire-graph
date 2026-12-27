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
  fragments of a section in natural file-name order (`99-…` before `100-…`),
  ahead of any entries already written in `CHANGELOG.md`.
- The file holds the entry text without the leading `- `, wrapped as it
  should appear. Follow the rest of `CHANGELOG.md`: describe user-visible
  behavior. A blank line starts a new paragraph of the same entry. Markdown
  headings are rejected; a line such as `#1234 is fixed` is text.
- The file is a plain file. Symlinks and submodules anywhere under
  `changelog.d/` are rejected, and a release never reads what they point to.

```text
changelog.d/fixed/1234-impact-method-callers.md:

`impact` no longer says "no callers" for a method called only through an
interface.
```

`python3 scripts/changelog.py check` validates the fragments, and
`python3 scripts/changelog.py preview` prints the `[Unreleased]` section as the
next release will write it.

## The pull request check

The `changelog` workflow fails a pull request for each of these that holds:

1. It edits `CHANGELOG.md`, the edit is not a release, and the pull request
   is not labeled `changelog-edit` (which allows correcting an entry that was
   already released).
2. It deletes a fragment and is not a release. No label or marker allows
   this. Moving or renaming a fragment, to fix its section for example, is not
   a deletion.
3. It is a release, and a fragment it releases reappears under another path.
4. It changes shipped code (`cmd/`, `internal/`, `rust/`, `action/`, `hooks/`,
   `skills/`, `.claude-plugin/`, `action.yml`, `entire-plugin.yml`, `go.mod`,
   any file the plugin's `hooks/hooks.json` or `.claude-plugin/plugin.json`
   runs through `${CLAUDE_PLUGIN_ROOT}`, and the legacy status line script
   `scripts/entire-graph-statusline.sh`, except tests and test data), adds no
   new fragment, is not a release and does not opt out. Editing or moving an
   existing fragment does not count as new. To opt out when users see no
   difference, put a line `Changelog: none` in the pull request description,
   or label the pull request `no-changelog`.

It also fails on any malformed fragment. A release is a `CHANGELOG.md` change
that is exactly what `release` writes from the fragments the pull request
deletes, whatever its labels. `DecisionTableTest` in
`scripts/changelog_test.py` lists the verdict for every combination.

## Releasing

`mise run changelog:release <version>` (for example `0.6.0`) moves the
fragments into `CHANGELOG.md` as `## [<version>] - <today>`, adds the compare
link and deletes the fragments. Commit the result in the release pull
request; the check accepts a `CHANGELOG.md` change that is exactly this
assembly. `--date YYYY-MM-DD` sets another date.
