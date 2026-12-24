use2 calls 日本() defined in the same file, but no CALLS edge use2 -> 日本 is
emitted, while the equivalent calls in the ASCII-named files (bom_fn ->
helper, use -> latin) resolve.

check: lacks CALLS Python:cjk.py:function:use2 -> Python:cjk.py:function:日本
