In a.py, caller calls 野() and caller2 calls 計算する(), both defined in the same
file, but only the ASCII call to field() produces a CALLS edge. The JavaScript
and Go files calling 野() likewise get no CALLS edge. Calls to non-ASCII
function names are dropped in all three languages.

check: lacks CALLS Python:a.py:function:caller -> Python:a.py:function:野
check: lacks CALLS Python:a.py:function:caller2 -> Python:a.py:function:計算する
check: lacks CALLS JavaScript:b.js:function:caller -> JavaScript:b.js:function:野
