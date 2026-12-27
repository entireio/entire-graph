Scala methods no longer appear to construct a class from its header,
a header default or an extractor pattern such as `case Box(n)`. Real
constructions such as `new Service(r)` keep their `CONSTRUCTS` edges.
Scala revision 5 refreshes cached graphs to retain infix calls such as
`this save(1).toInt`, generic calls and generic constructions. A timeout
restoring Scala call sites gets a bounded retry before reporting incomplete
relations.
