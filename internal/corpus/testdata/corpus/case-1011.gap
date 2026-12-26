For Python, class R1(PB[int]) and R2(Mixin, PB[list[str]]) lack EXTENDS edges
to PB (R2 only extends Mixin) and R1.go's self.m() is unresolved, whereas
R3(base2.PB) and R4(PB) correctly extend PB. Subscripted generic base classes
are dropped, unlike the Java, C# and TypeScript equivalents in the same
fixture.

check: lacks EXTENDS Python:r.py:class:R1 -> Python:base2.py:class:PB
check: lacks EXTENDS Python:r.py:class:R2 -> Python:base2.py:class:PB
