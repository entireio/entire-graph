Go HTTP route extraction in the default Rust engine now tracks lexical
scope, router rewrites, router fields and router parameters. Line breaks,
comments, parentheses and explicit pointer dereferences preserve the
handler and route placement on a known router. Function
parameters, closure parameters, range variables, and reassigned package
variables no longer resolve route paths or prefixes through a package constant
of the same name. Unknown paths and prefixes give no route. Routes are
suppressed when `http.StripPrefix` applies through router `Use` closures,
captured `Use` methods, middleware variables, functions or local factories.
This includes same-file helpers that wrap a handler or install middleware
on a caller's router, even through another helper. A closure that replaces a
router field invalidates its registrations while preserving unrelated fields.
Stripping follows a shared router pointer through value receivers, pointer
receivers and helper arguments. Replacing a field on a copied struct leaves
the original field intact. A saved pointer keeps its original object when
the variable is reassigned. A helper that replaces a field through a pointer
changes which router the caller uses. When two arguments point to one
object, both see the incoming fields and share subsequent writes.
Separate routers can use the same field name. Positional struct literals
follow the field order declared in scope. An unnamed receiver or blank
parameter preserves the router's prefix and serving status.
The same rewrite and escape checks apply to routers, groups and middleware
variables used in `Use`.
A middleware variable reassigned after `Use` keeps the router's routes, and a
named result shadows a package constant of the same name. A sub-router
mounted inside a `Route` or `Group` closure takes the closure's prefix. A
`Mount` gives no route where the code does not show that it runs once: inside
an `if`, a loop or a closure the sub-router was not created in, or for a
router field, a group, or a router whose framework does not strip the mount
prefix. An assignment updates the name where it was declared, with every right side
evaluated first; one made in a branch or a loop body is known later in that
branch and leaves the router unknown after it.

Struct-field routers (including `*chi.Mux`, `*echo.Echo`, `*gin.Engine`,
`*fiber.App`, `*mux.Router`, `*httprouter.Router`, and fields assigned from
constructors such as `mux.NewRouter()`) now support route extraction as well
as `http.StripPrefix`, `Mount`, and `Use` suppression, while excluding
non-router, ambiguous, or group-assigned fields and undeclared package
selectors. Root router parameters including `*fiber.App` and `*chi.Mux`
(emitted with `ROUTE_PREFIX_UNRESOLVED`, confidence 0.66 or 0.5, resolution
`pattern`) as well as `*gin.Engine`, `*echo.Echo`, and `*httprouter.Router`
are supported, with same-file caller taint propagation (for example, passing
`app.Group("/api")` omits the parameter's routes). A local `http.ServeMux` built and returned from a function keeps its
unplaced routes, as before.

Calls through a middleware field or a local copy of it now account for the
receiver type and the handler passed to the call. A call that wraps a
different handler leaves the route intact. An imported middleware factory
can take data such as a duration, a typed configuration field or an options
literal without losing routes because another function strips a prefix.
Callbacks and unknown arguments still require conservative handling. A
stripping helper stored in another middleware field or package variable
continues to suppress the unstripped route.

Named handlers follow stable local aliases and known method receivers.
When a handler lives in another file or package, comes from a parameter,
or may change before a closure runs, the route stays on the enclosing
registration site with pattern confidence. This also preserves registrations
through a router type declared in another file, a dereferenced function
pointer, or a handler received from a channel. An ambiguous method name
does not give a link to an unrelated handler.

Go identity revision rises from 4 to 14, so cached Go graphs are rebuilt once
with the corrected routes.

A variable copied from a constant (`p := initial`) no longer supplies a
route path. Calls through a known function or method value keep the router
in its declared parameter slot. Both `S.reg(S{}, mux)` and
`(*S).reg(&S{}, mux)` pass `mux` to the same slot as a bound method call.
A saved method keeps its receiver. If a callback escapes or a rewrite
makes the caller uncertain, the affected parameter routes are omitted.

A route registered in a closure is lost when its middleware variable is later
assigned a stripping helper, even if the closure runs only before that
assignment.

A struct field that is ever given a stripping helper in the file gives no
route where it is used as middleware, even after it is overwritten with a
middleware that does not strip.

A struct field written from an untracked value (a local, a parameter, a call
result, or a function literal that uses names it does not declare) in a file
that contains stripping code gives no route where it is used as middleware.

A package-level middleware variable is classified like a field, from its
initializer and every write to it in the file. One ever assigned a stripping
helper gives no route, even where it is used before that assignment, and one
written from a same-file call result in a file that contains stripping code
gives no route.
