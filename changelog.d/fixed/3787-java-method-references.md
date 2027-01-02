Java method references such as `Tool::clean` now appear as value uses in
`neighbors` and `impact` with the full profile. The Java revision rises to
22 so caches reflect which names are visible in loop headers, resource
declarations, exception handlers and statements after labeled loops.
An override keeps a reference only when it replaces every visible inherited
signature with the same name. Identically spelled nested parameter types
can still name different classes in different packages or scopes.
