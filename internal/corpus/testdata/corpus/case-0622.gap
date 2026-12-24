lib/brace.ex uses `alias Foo.{Bar, Baz}` and calls Bar.run(x) and Baz.go(x),
but the output has no CALLS edges from Brace.call to Foo.Bar.run or
Foo.Baz.go, and no IMPORTS edge. The single-alias and fully-qualified cases
resolve, so the brace form should too.
