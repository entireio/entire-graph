Scala methods no longer appear to construct a class from its header,
a header default or an extractor pattern such as `case Box(n)`. Real
constructions such as `new Service(r)` keep their `CONSTRUCTS` edges.
Scala revision 4 refreshes cached graphs to include parenthesized infix
calls, generic calls and generic constructions. A timeout restoring Scala
call sites gets a bounded retry before reporting incomplete relations.
