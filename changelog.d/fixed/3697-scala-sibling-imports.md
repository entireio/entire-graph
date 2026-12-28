Scala calls in the full profile now resolve named and wildcard imports
when a sibling method defines a local function with the same name.
The local function still takes precedence inside its own scope.
Cross-file imports keep their import evidence. A visible template
method with an unsupported signature still blocks a competing import.
Calls remain unresolved when a visible overload with an unsupported
signature could change the selected target. Private methods outside
the caller’s scope no longer hide inherited calls or compete with
visible wildcard imports. A companion can still import an ordinary
private method, so competing wildcard imports remain ambiguous.
