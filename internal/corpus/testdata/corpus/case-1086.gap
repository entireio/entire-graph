ascii_fn calls the Korean-named function 계산(1) defined in the same file, but
no CALLS edge from ascii_fn to 계산 is emitted. A call to a function with a non-
ASCII name should resolve just like an ASCII one.

check: lacks CALLS Python:한글모듈.py:function:ascii_fn -> Python:한글모듈.py:function:계산
