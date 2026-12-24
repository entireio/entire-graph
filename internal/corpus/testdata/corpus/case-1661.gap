Classes TwoBare, TwoBareLines and interface Iface, annotated with two
annotations, are missing from symbols. Their methods g1, g3 and g7 are emitted
as top-level functions with no container. TwoArgs, Obj and Host are correct,
so the dropping is inconsistent.

check: lacks symbol Kotlin:A.kt:class:TwoBare 
check: shows symbol Kotlin:A.kt:function:g1 8-8
