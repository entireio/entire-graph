Scala methods no longer appear to construct a class from its header,
a header default or an extractor pattern such as `case Box(n)`. Real
constructions such as `new Service(r)` keep their `CONSTRUCTS` edges.
Scala revision 3 refreshes cached graphs containing the spurious edges.
