The new core resolves user calls and constructors named like Go built-ins or
JavaScript globals through the caller’s language and scope. The core identity
revision increases to invalidate cached call edges across languages.
The C identity revision also increases so cached calls reflect static
functions reached through relative, conditional and nested includes.
The Kotlin revision increases to discard cached calls to unrelated
classes’ print and println methods.
