A bare call such as `fetch()` in a Java, C#, Kotlin, Scala or Swift method no
longer links to a same-named method of an unrelated class in the same file.
The link is left out only where that file shows everything the call can reach:
it parses without an error, has no static or wildcard import, and declares
every base of the caller's class and of the classes around it. All other calls
link as before.
