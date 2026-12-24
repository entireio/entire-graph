In a.py, caller calls 野() and caller2 calls 計算する(), both defined in the same
file, but only the ASCII call to field() produces a CALLS edge. The JavaScript
and Go files calling 野() likewise get no CALLS edge. Calls to non-ASCII
function names are dropped in all three languages.
