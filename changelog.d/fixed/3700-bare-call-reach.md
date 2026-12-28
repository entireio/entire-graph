A bare call such as `fetch()` in Java, C#, C++, Kotlin, Scala, Swift, Dart,
Groovy, Rust and Elixir no longer links to a same-named method of a class
the caller cannot reach: its own class, an enclosing class, another part of
it, or an ancestor. This also holds when the caller's class extends one from
outside the repository, such as an Android `Activity`. Where a class header or
the code around the call cannot be read with confidence, the links stay.

Inheritance is now recorded for a C# base with constructor arguments
(`class C(int x) : Base(x)`), a Dart mixin application (`class C = A with M`)
and a Dart base whose name contains `$`.
