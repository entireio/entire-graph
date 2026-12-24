`resourceDBProvider` calls `dbimpl.ProvideResourceDB(name)` inside a func
literal, and `cmd/m.go` imports dbimpl. The output has IMPORTS to d.go but no
CALLS edge to `dbimpl/d.go:ProvideResourceDB` from the variable or the file.
The imported call is missing.

check: lacks CALLS Go:cmd/m.go:variable:resourceDBProvider -> Go:dbimpl/d.go:function:ProvideResourceDB
