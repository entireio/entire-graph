Dog < Animal and Cat < M::Base are Ruby inheritance declarations, but no
EXTENDS/INHERITS relation is emitted for either class. Expect EXTENDS Dog ->
Animal and Cat -> Base.
