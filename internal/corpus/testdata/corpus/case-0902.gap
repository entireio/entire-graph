Entry.positive, negative and explicit call Rule.ready() where Rule is the
imported object, but each also gets a CALLS edge to Typed.ready
(import_resolved 0.84), a method of an unrelated class. Only the edge to
Rule.ready is correct.

check: shows CALLS Kotlin:use.kt:method:Entry.positive -> Kotlin:Rule.kt:method:Typed.ready
check: shows CALLS Kotlin:use.kt:method:Entry.negative -> Kotlin:Rule.kt:method:Typed.ready
check: shows CALLS Kotlin:use.kt:method:Entry.explicit -> Kotlin:Rule.kt:method:Typed.ready
