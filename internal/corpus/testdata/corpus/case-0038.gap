In core.clj, `(b/helper x)` with `[app.b :as b]` should link run to
src/app/b.clj helper. Output has no CALLS edge at all, while the same alias
pattern in the neighbouring fixture with only one helper resolves.
