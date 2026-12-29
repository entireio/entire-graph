Graph now finds more Swift calls through `Self`, static and stored
properties, factory results, tuple bindings, unwrapped optionals, and
`forEach` parameters. Graph checks which local declaration applies at
each call and uses argument labels to distinguish overloads.
When the Swift caller list is empty, JSON includes
`W_SWIFT_CALLERS_MAY_BE_MISSING`. Text and agent output show the same warning.

The Swift parser accepts empty tuple values, local `nonisolated(unsafe)`
declarations, and leading multiplication and remainder operators. The
Swift identity revision increases to invalidate stale cached results.
