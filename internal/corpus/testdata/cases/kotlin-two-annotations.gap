Classes Both, Swapped and Multiline are missing from symbols. Their methods
go, go3 and go4 are emitted as top-level functions (Kotlin:A.kt:function:go,
go3, go4) instead of methods of those classes. Correct output would show class
Both/Swapped/Multiline with methods Both.go, Swapped.go3 and Multiline.go4
contained in them, as OneArg/OneBare/Plain are.
