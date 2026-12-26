New unreleased entries are kept as one file per change under `changelog.d/`
and enter `CHANGELOG.md` only at a release, so its `[Unreleased]` section no
longer lists them as they land. To see what the next release will list, read
`changelog.d/` or run `python3 scripts/changelog.py preview`.
