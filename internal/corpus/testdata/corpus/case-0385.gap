`class E(GBase[int])` subclasses GBase, which is imported from pkg.base and
defined in the fixture. The output has EXTENDS/INHERITS edges for A, C, D and
F, but none for E -> pkg/base.py:class:GBase. The subscripted generic base is
dropped. Correct output would include EXTENDS and INHERITS from child.py class
E to class GBase.

check: lacks EXTENDS Python:child.py:class:E -> Python:pkg/base.py:class:GBase
check: lacks INHERITS Python:child.py:class:E -> Python:pkg/base.py:class:GBase
