Java method references such as `Tool::clean` now appear as value uses in
`neighbors` and `impact` with the full profile. The Java revision rises to
19 so caches reflect the nearest visible type, including in loop headers,
and exclude shadowed or overloaded methods.
