The output has CALLS Go:a.go:field:Inline.r -> function:Read and CALLS
function:take -> function:Close. These come from interface method specs inside
an inline interface type (field type and parameter type), not from any call
expression, and they resolve to unrelated top-level functions. Correct output
would show no CALLS edges here.

check: shows CALLS Go:a.go:field:Inline.r -> Go:a.go:function:Read
check: shows CALLS Go:a.go:function:take -> Go:a.go:function:Close
