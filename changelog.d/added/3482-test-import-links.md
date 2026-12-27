A test is now linked to the code it calls even when the names do not match:
in the full profile, a test function in a conventional test file, named like
a test or marked as one (a Java or Kotlin test annotation, a C# test
attribute, a Rust test attribute or a Python `istest` decorator), that
calls a symbol through a resolved import (or, in Go, in its own package),
directly or through a helper of its own file, gets a `TESTS` relation with
`test_import_call` evidence. A symbol that is imported but only named in a
string or comment gets none.
