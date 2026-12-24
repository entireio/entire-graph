In nfc.py, use() returns café() and café is defined in the same file, but no
CALLS edge use -> café is emitted. The ASCII-named TypeScript equivalent in
the same fixture does get its call edge. Correct output would include the call
edge to the non-ASCII-named function.

check: lacks CALLS Python:nfc.py:function:use -> Python:nfc.py:function:café
