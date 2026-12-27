`fetch()` in Caller.go names a function of Caller or of a module Caller
imports; Service is neither, so the call does not reach Service.fetch.
The resolver does not read Elixir imports and leaves Elixir bare calls
bound by name, so it links both the function and the module to
Service.fetch. Correct output would show neither edge.

check: shows CALLS Elixir:unrelated.ex:method:Caller.go -> Elixir:unrelated.ex:method:Service.fetch
check: shows CALLS Elixir:unrelated.ex:module:Caller -> Elixir:unrelated.ex:method:Service.fetch
