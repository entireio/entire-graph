Sibling.go calls fmt(x) without importing Helpers, but the output resolves it
to Helpers.fmt. The output also has CALLS module Importer -> Nested.inner
(exact), though nothing in the file calls inner. Only the import-covered
callers Importer.show and Nested.inner should reach Helpers.fmt.

check: shows CALLS Elixir:lib/pair.ex:method:Sibling.go -> Elixir:lib/helpers.ex:method:Helpers.fmt
check: shows CALLS Elixir:lib/pair.ex:module:Importer -> Elixir:lib/pair.ex:method:Nested.inner
