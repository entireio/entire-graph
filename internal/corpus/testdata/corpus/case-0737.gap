The call to `b.set()` in `callerK` still lacks a CALLS edge to
`LeftK.Builder.set` after `val b = LeftK.Builder()`. Both builders and their
methods have distinct owners.

check: lacks CALLS Kotlin:Nested.kt:function:callerK -> Kotlin:Nested.kt:method:LeftK.Builder.set
