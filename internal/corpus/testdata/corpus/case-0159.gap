Calls to functions with non-ASCII names produce no edges: Go Run -> 世界,
JavaScript run -> café, Python вызов -> привет, go -> привет, and use ->
Größe.länge are all missing. The only relation is IMPORTS main.py ->
doc/modul.py. Correct output would show the same-file CALLS edges and the
imported call go -> привет.

check: lacks CALLS Go:a.go:function:Run -> Go:a.go:function:世界
check: lacks CALLS JavaScript:a.js:function:run -> JavaScript:a.js:function:café
check: lacks CALLS Python:main.py:function:go -> Python:doc/modul.py:function:привет
