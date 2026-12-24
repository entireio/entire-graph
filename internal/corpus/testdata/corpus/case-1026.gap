Dog < Animal and Cat < M::Base are Ruby inheritance declarations, but no
EXTENDS/INHERITS relation is emitted for either class. Expect EXTENDS Dog ->
Animal and Cat -> Base.

check: lacks EXTENDS Ruby:a.rb:class:Dog -> Ruby:a.rb:class:Animal
check: lacks EXTENDS Ruby:a.rb:class:Cat -> Ruby:a.rb:class:Base
