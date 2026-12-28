Kotlin calls on typed receivers now follow the declared type's scope.
Block-local classes shadow imports, and method lookup across source sets
stays within the same qualified type. The Kotlin identity revision
advances to invalidate cached call edges.
