Go HTTP route extraction in the default Rust engine now tracks lexical
scope, router rewrites, router fields and router parameters. Function
parameters, closure parameters, range variables, and reassigned package
variables no longer resolve route paths or prefixes through a package constant
of the same name; where a value is unknown, no route is emitted. Routes are
suppressed when `http.StripPrefix` applies through router `Use` closures,
local middleware variables, middleware functions or factories, or same-file
helper functions (including transitive helpers), and when routers, groups, or
middleware variables used in `Use` are rewritten or escape inside a closure.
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

Go identity revision rises from 4 to 8, so cached Go graphs are rebuilt once
with the corrected routes.

A variable copied from a constant (`p := initial`) is not followed as a
route path, as in the Go fallback: such a route is no longer emitted. A
function or method with a router parameter that is used as a value (aliased,
passed or stored) leaves its parameter routes out.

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
gives no route. A method
expression call (`S.reg(S{}, mux)`) forwards its router to that method; the
route is placed, where it was unplaced before.
