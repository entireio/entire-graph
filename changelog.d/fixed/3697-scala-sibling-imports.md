Scala calls in the full profile now resolve named and wildcard imports
when a sibling method defines a local function with the same name.
The local function still takes precedence inside its own scope.
