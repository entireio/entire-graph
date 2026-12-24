mk() returns Color, and Main.kt imports android.graphics.Color, so Color
refers to the external class; the call Color() correctly goes to external
android.graphics.Color. But RETURNS_TYPE and USES_TYPE from mk go to the
unrelated, unimported class b/ui/theme/Color.kt:Color by name only. Correct
output would not link mk's return type to the other-package Color.

check: shows RETURNS_TYPE Kotlin:a/Main.kt:function:mk -> Kotlin:b/ui/theme/Color.kt:class:Color
check: shows USES_TYPE Kotlin:a/Main.kt:function:mk -> Kotlin:b/ui/theme/Color.kt:class:Color
