The unqualified `min(1, 2)` in db.go and `min(3, 4)` in noimp/n.go are Go
builtins, but they are resolved to `util/u.go:min`. noimp never imports util,
and db only imports util for `util.Real`. Correct output would have no CALLS
edge to util.min, and no DATA_FLOWS from it, from either caller.

check: shows CALLS Go:db/db.go:function:Add -> Go:util/u.go:function:min
check: shows CALLS Go:noimp/n.go:function:N -> Go:util/u.go:function:min
