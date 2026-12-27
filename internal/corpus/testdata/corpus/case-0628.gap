The output has CALLS module Importer -> Nested.inner (exact), though nothing
in the file calls inner: Importer imports Helpers, so its bare calls are left
to the name match.

check: shows CALLS Elixir:lib/pair.ex:module:Importer -> Elixir:lib/pair.ex:method:Nested.inner
