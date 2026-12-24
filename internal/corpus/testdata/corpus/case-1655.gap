The CALLS edge Inline.r (a field) -> function Read is wrong. The call r.Read()
is made in method Inline.Use, not by the field, and r is an inline interface,
so it should not resolve to the free function Read. A field is not a caller,
so the edge's source is wrong.

check: shows CALLS Go:worker.go:field:Inline.r -> Go:worker.go:function:Read
