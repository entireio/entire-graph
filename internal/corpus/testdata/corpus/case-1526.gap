Ruby `class Kid < Base` produces no EXTENDS or INHERITS edge Kid -> Base, and
`Base.new` in Kid.run produces no CONSTRUCTS edge, while the equivalent
C++/Kotlin/Scala/Swift declarations in the same fixture all do. Correct output
would include both Ruby edges.

check: lacks INHERITS Ruby:a.rb:class:Kid -> Ruby:a.rb:class:Base
check: lacks EXTENDS Ruby:a.rb:class:Kid -> Ruby:a.rb:class:Base
check: lacks CONSTRUCTS Ruby:a.rb:method:Kid.run -> Ruby:a.rb:class:Base
