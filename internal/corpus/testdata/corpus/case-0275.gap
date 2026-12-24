Kotlin shadowing is ignored. Panel.parameter has a parameter named Fallback of
type Theme, and Panel.local has a local val Fallback of type Alt, yet both
emit CALLS to the object Fallback.icon in addition to the correct Theme.icon
and Alt.icon. USES_TYPE parameter -> class Fallback is also wrong. Correct
output would resolve those calls only to Theme.icon and Alt.icon.

check: shows CALLS Kotlin:Panel.kt:method:Panel.parameter -> Kotlin:Panel.kt:method:Fallback.icon
check: shows CALLS Kotlin:Panel.kt:method:Panel.local -> Kotlin:Panel.kt:method:Fallback.icon
check: shows USES_TYPE Kotlin:Panel.kt:method:Panel.parameter -> Kotlin:Panel.kt:class:Fallback
