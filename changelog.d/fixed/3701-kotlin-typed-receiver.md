Kotlin calls on typed receivers now follow the declared type's scope.
An unrelated class with the same name no longer wins just because it
defines the method. The Kotlin identity revision advances to invalidate
cached call edges.
