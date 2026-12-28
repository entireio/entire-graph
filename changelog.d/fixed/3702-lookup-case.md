`def`, `neighbors` and `impact` now label case-insensitive matches and
exit 2 for them. Exact spelling wins. If the owner differs in case,
`store.record` prefers `Store.record` over `Store.Record`.
