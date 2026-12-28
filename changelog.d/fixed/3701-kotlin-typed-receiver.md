Kotlin calls on typed receivers now follow the declared type's scope.
Block-local classes shadow imports. A nested type parameter shadows a
local class of the same name, so calls use the parameter's bound.
Method lookup across source sets stays within the same qualified type.
The Kotlin identity revision advances to invalidate cached call edges.
