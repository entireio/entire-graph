C# calls such as `Fetch()` no longer link to unrelated methods in the same
file or another file when the caller’s class and bases are known. The check
reads base types without constructor arguments, so `Base(x)` still brings
`Base` into scope. The C# identity revision increases to refresh cached calls.
