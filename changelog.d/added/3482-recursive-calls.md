Direct recursion is now an edge: a C, Go, Python or Rust function that calls
itself gets one `CALLS` edge to itself, marked recursive by a first evidence
item of kind `recursive`, wherever the call can bind to nothing else; a
component that renders itself carries the same mark. The edge never counts
as a caller, callee or dependent: `impact`, `risk` and `neighbors` report the
same counts as before, `context` spends no relation slot on it, and search
ranking ignores it.
