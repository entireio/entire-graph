`use()` calls `café_total()`, defined in the same file, but there is no CALLS
use -> café_total edge. The non-ASCII identifier call is dropped.

check: lacks CALLS Python:a.py:function:use -> Python:a.py:function:café_total
