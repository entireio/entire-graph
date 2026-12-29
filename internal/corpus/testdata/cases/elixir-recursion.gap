Steps.scale/1 calls Steps.scale/2. The local call scan skips the caller's
name before selecting a target by arity, so the ordinary call is missing.

check: lacks CALLS Elixir:steps.ex:method:Steps.scale#sig:4ffc8c1f0c0957a8 -> Elixir:steps.ex:method:Steps.scale#sig:07e308bd7fc83870
