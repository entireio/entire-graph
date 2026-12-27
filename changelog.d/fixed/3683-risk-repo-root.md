`risk` now refuses a `--repo` that names a subdirectory of the checkout,
exiting with code 1 before building a snapshot, matching `diff`, `commit`,
`checkpoint`, and `relation-diff`. Omit `--repo` when running from inside a
subdirectory to report on the whole checkout with root-relative paths.
