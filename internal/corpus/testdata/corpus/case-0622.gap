lib/brace.ex uses `alias Foo.{Bar, Baz}` and calls Bar.run(x) and Baz.go(x),
but the output has no CALLS edges from Brace.call to Foo.Bar.run or
Foo.Baz.go, and no IMPORTS edge. The single-alias and fully-qualified cases
resolve, so the brace form should too.

check: lacks CALLS Elixir:lib/brace.ex:method:Brace.call -> Elixir:lib/foo/bar.ex:method:Foo.Bar.run
check: lacks CALLS Elixir:lib/brace.ex:method:Brace.call -> Elixir:lib/foo/baz.ex:method:Foo.Baz.go
check: lacks IMPORTS file:lib/brace.ex -> file:lib/foo/bar.ex
