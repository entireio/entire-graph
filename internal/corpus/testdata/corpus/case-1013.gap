In caller(), 'from absent_external_package import main' makes main() refer to
the external import, but the output has CALLS caller -> mod.py main (exact).
The local import shadows the module-level main, so the edge to the local main
is wrong; only control() should call it.

check: shows CALLS Python:mod.py:function:caller -> Python:mod.py:function:main
