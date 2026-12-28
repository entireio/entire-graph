Laravel route discovery now follows nested groups and included route files,
resolves qualified and unambiguous legacy string controllers, and recognizes
nested resources with shallow member routes, custom parameters, method
lists and invokable controllers. Registrations with the same path and
handler retain distinct HTTP method evidence. Empty prefix segments no
longer add extra slashes. Legacy controller strings that already start
with the group namespace keep their original name.
Commented registrations no longer produce routes. Prefixes over 4,096
bytes and unresolved or excessive mounts produce a file-scoped diagnostic.
The PHP identity revision advances to invalidate cached route results.
