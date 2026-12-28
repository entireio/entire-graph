Laravel route discovery now follows nested groups and included route files,
resolves qualified and unambiguous legacy string controllers, and recognizes
nested resources with custom parameters, method lists and invokable
controllers.
Commented registrations no longer produce routes. Unresolved or excessive
mounts produce a file-scoped diagnostic.
The PHP identity revision advances to invalidate cached route results.
