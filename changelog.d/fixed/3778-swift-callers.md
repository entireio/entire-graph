Graph now finds more Swift calls through `Self`, static and stored
properties, file-level variables, generic types, protocol parameters,
factory results, tuple bindings, unwrapped optionals, and `forEach`
parameters. This includes factory calls with `try` or `await` and calls
such as `shared.run()` in a static or class method. Graph checks local
bindings in conditions, `where` clauses, and closure capture lists.
Graph also recognizes force-unwrapped results and each variable in a
declaration with multiple bindings. Each stored property includes its
own initializer in its source range and body hash. Calls in nested
functions appear under the nested function.
Argument labels distinguish overloads with default parameters.
When the Swift caller list is empty, JSON includes
`W_SWIFT_CALLERS_MAY_BE_MISSING`. Text and agent output show the same warning.

The Swift parser accepts empty tuple values, local `nonisolated(unsafe)`
declarations, and leading multiplication and remainder operators. The
Swift identity revision increases to invalidate stale cached results.
