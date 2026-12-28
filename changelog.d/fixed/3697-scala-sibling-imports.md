Scala calls in the full profile now resolve named and wildcard imports
when a sibling method defines a local function with the same name.
The local function still takes precedence inside its own scope.
Cross-file imports keep their import evidence, and a template method
with an unsupported signature still blocks a competing import.
Calls remain unresolved when an overload with an unsupported
signature could change the selected target.
