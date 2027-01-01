Java method references such as `Tool::clean` now appear as value uses in
`neighbors` and `impact` with the full profile. The Java revision rises to
18 so caches pick up links to the nearest visible type and exclude
shadowed or overloaded methods.
