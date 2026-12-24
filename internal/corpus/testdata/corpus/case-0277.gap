Widget.viaParam takes a parameter named render (a lambda) and calls render(1),
but a CALLS edge to the member method Widget.render is emitted, so the
parameter is shadowed incorrectly. Correct output would not link viaParam to
Widget.render; only viaMember and viaThis should call it.

check: shows CALLS Kotlin:Widget.kt:method:Widget.viaParam -> Kotlin:Widget.kt:method:Widget.render
