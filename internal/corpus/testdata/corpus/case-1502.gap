Kotlin Kid.run calls helper() with `import app.helper`, and kt/Gear.kt defines
top-level fun helper in package app. The call resolves to
external:symbol:app.helper.helper instead of
Kotlin:kt/Gear.kt:function:helper, and the import is recorded as external.
Correct output would resolve both to the in-repo function.

check: shows CALLS Kotlin:kt/Kid.kt:method:Kid.run -> external:symbol:app.helper.helper
check: lacks CALLS Kotlin:kt/Kid.kt:method:Kid.run -> Kotlin:kt/Gear.kt:function:helper
