Graph now finds more Swift calls through `Self`, static and stored
properties, file-level variables, generic types, protocol parameters,
factory results, tuple bindings, unwrapped optionals, and `forEach`
parameters. This includes factory calls with `try` or `await` and calls
such as `shared.run()` in a static or class method. Graph checks local
bindings in conditions, `where` clauses, and closure capture lists.
Graph also recognizes casts, force-unwrapped results, and each variable
in a declaration with multiple bindings. Graph finds calls through
properties declared in protocols and properties with a protocol type.
A local closure call no longer counts as a call to a method with the same name.
Each stored property includes its own initializer in its source range and
body hash. Calls in nested functions appear only under the nested
function, including calls through variables named `copy` or `consume`.
Swift subscripts have their own method records. Calls in nested
initializers, deinitializers, and subscripts appear under those methods.
Graph can still infer a property type from its constructor when another
part of the file has a syntax error.
Inside a local type, a property can have the same name as an outer
variable without losing calls to that property.
File-level aliases keep their original meaning when a method has a
property with the same name as the aliased variable.
Argument labels distinguish overloads with default parameters.
When the Swift caller list is empty, JSON includes
`W_SWIFT_CALLERS_MAY_BE_MISSING`. Text and agent output show the same warning.

The Swift parser accepts empty tuple values, local `nonisolated(unsafe)`
declarations, and leading multiplication and remainder operators. The
Swift identity revision increases to invalidate stale cached results.
