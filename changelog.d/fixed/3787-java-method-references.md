Java method references such as `Tool::clean` now appear as value uses in
`neighbors` and `impact` with the full profile. The Java revision rises to
17 so caches pick up the new links and exclude shadowed or overloaded
methods.
