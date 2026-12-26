Nested.kt contains valid Kotlin (`class LeftK { class Builder { fun set() {} }
}`) yet is reported as a syntax error. The symbols LeftK and RightK are
missing entirely, and the two Builder classes appear as top-level orphans with
no container. Correct output would show LeftK and RightK, with each Builder
(and its set method) contained in its outer class, and a CALLS edge from
callerK to the Builder.set.

check: lacks symbol Kotlin:Nested.kt:class:LeftK 
check: shows symbol Kotlin:Nested.kt:class:Builder#sig:c75d284049c0e085 1-1
check: lacks CALLS Kotlin:Nested.kt:function:callerK -> Kotlin:Nested.kt:method:Builder.set#sig:9e45ba2e05e18cb8
