Ruby `class Kid < Base` produces no EXTENDS or INHERITS edge Kid -> Base, and
`Base.new` in Kid.run produces no CONSTRUCTS edge, while the equivalent
C++/Kotlin/Scala/Swift declarations in the same fixture all do. Correct output
would include both Ruby edges.
