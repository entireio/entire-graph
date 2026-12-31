Calls to nested local functions are missing. sibling() calls inner(), outer()
calls sibling(), and shadow() calls its own local helper(), but none of CALLS
sibling -> inner, outer -> sibling or shadow -> helper#2 appear. Only inner ->
top-level helper is emitted. Correct output would add those three edges, with
shadow resolving to the nested helper rather than the module-level one.

check: lacks CALLS Python:n.py:function:sibling -> Python:n.py:function:inner
check: lacks CALLS Python:n.py:function:outer -> Python:n.py:function:sibling
check: lacks CALLS Python:n.py:function:shadow -> Python:n.py:function:helper#sig:4fd83bc1b168c988#2
