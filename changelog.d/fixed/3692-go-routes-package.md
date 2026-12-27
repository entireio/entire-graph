Go route detection now works across all files of a Go package (same directory
and `package` clause, keeping `pkg` and `pkg_test` separate and isolating
malformed files). Handlers, struct-field routers (the seven root types plus
constructor-assigned fields), package-level router variables, and
package-level string constants or never-written string vars now resolve from
other files in the same package, while keeping lexical shadowing and leaving
reassigned, addressed, duplicate, escaped, non-root, group, and
conflicting-framework routers unknown. Returned routers from a factory in
another file of the package keep their routes with the caller's static mount
prefix; same-file returned routers and unmounted or `StripPrefix`-wrapped
routers stay omitted. Bare names never resolve across different packages
without an import link.

Each handler resolved by a Go route registration also receives an inbound
`CALLS` edge from the registering function (`resolution: "exact"` same-file,
`"package"` cross-file, evidence `go_route_handler_call`), so
`neighbors --direction in` on the handler lists the registering function.
Editing one file in a Go package re-derives routes only for that package.
