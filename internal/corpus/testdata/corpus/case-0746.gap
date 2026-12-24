`db.Add` calls the builtin `clear(s)` and `append`, but the output links `Add
-> svc/hist.go:clear` (a zero-arg function in a different, non-imported
package). It also shows DATA_FLOWS from the method `metricHistory.append` into
`Add` and `Same`, as if the builtin `append` were that method. Builtin calls
should stay unresolved, not bind to unrelated same-named symbols in another
package.

check: shows CALLS Go:db/db.go:function:Add -> Go:svc/hist.go:function:clear
check: shows DATA_FLOWS Go:svc/hist.go:method:metricHistory.append -> Go:db/db.go:function:Add
