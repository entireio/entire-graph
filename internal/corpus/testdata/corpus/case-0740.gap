In C#, Kotlin and C++, both callers still resolve to the two-parameter
overload. The first caller passes one string argument and should resolve
to the single-parameter overload.

check: shows CALLS C#:Over.cs:method:OverC.C1 -> C#:Over.cs:method:OverC.Run#sig:0eae5ac22152b3b6
check: lacks CALLS Kotlin:Over.kt:method:OverK.c1 -> Kotlin:Over.kt:method:OverK.run#sig:cd4591fc8a821ecb
