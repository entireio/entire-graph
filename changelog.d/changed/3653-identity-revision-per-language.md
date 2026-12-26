Each language now has its own parser identity revision, plus one core revision
for changes shared by all languages. A correction in one language invalidates
only the cached extractions of that language and the cached snapshots of
repositories that contain it, instead of every cache. Files read partly by
another language's extractor, such as component script blocks and Razor
views, follow that language's revision too. `identity_revision` stays
one opaque string in `version --json`, the stream header and the `diff`
envelope, now derived from these values; `capabilities --json` lists them in a
new `identity_revisions` field.

This release changes `identity_revision` once, from `60` to a derived value
such as `61-0346fdd26a05c434`, without changing any symbol ID. Entire Brain
users run `entire brain refresh`, then `entire brain entities migrate` in each
repository with entity history.
