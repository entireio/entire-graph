Graph now finds more Swift calls through `Self`, static and stored
properties, factory results, tuple bindings, unwrapped optionals, and
`forEach` parameters. The agent output warns about possible missing
Swift callers when the caller list is empty.

The Swift parser accepts empty tuple values, local `nonisolated(unsafe)`
declarations, and leading multiplication and remainder operators. The
Swift identity revision increases to invalidate stale cached results.
