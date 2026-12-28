The Rust engine now resolves Go HTTP registrations across files in the same
directory and package. Routes point to their handlers, and
`neighbors --direction in` shows the registering function. The resolver follows
router fields, package variables, string constants and static mounts of chi
and Fiber routers returned by sibling files. It no longer guesses a root route
for an undeclared receiver. Go identity revision 15 refreshes cached routes
and handler calls on upgrade.
