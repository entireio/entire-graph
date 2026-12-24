caller() returns 野(), a call to the function 野 defined in the same file, but
no CALLS edge is emitted. Calls to non-ASCII-named functions are dropped.
Correct output would have CALLS caller -> 野.

check: lacks CALLS Python:a.py:function:caller -> Python:a.py:function:野
