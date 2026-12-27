Direct recursion is now an edge: a function that calls itself gets one
`CALLS` edge to itself, marked recursive by a first evidence item of kind
`recursive`, wherever the call can bind to nothing else. The edge never counts
as a caller, callee or dependent: `impact`, `risk` and `neighbors` report the
same counts as before, and search ranking ignores it.
