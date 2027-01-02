The new core resolves user calls and constructors named like Go built-ins or
JavaScript globals through the caller’s language and scope. The core identity
revision increases to invalidate cached call edges across languages.
The C revision invalidates calls through hidden function pointers of any
name and refreshes static targets reached through includes or macro
expansion, including definitions included after a visible prototype.
Functions in included headers can use declarations before the include.
The Java revision refreshes constructor calls that incorrectly selected
a class outside the caller’s package instead of an implicit runtime type.
The Kotlin revision refreshes implicit print and println calls using the
same bounded supertype lookup as other inherited methods. It also invalidates
constructor calls to unrelated packages that hid implicit runtime types.
The Swift revision removes bare calls to methods without a reachable
receiver, including unrelated methods named `print`. Swift and Kotlin
revisions also refresh calls where a same-file function hid an inherited
method or a method declared in a separate extension. They refresh
overload targets and free calls through shared ancestors. Kotlin also
refreshes calls inside extensions and data classes, and drops flows
to methods outside the receiver’s scope.
Rust and Rattle revisions refresh generic calls on typed constants and
calls written with raw identifiers. Qualified generic calls keep their
module target even when the caller defines a function with the same name.
The revisions also prevent generic calls from selecting a module function
with no generic parameters.
