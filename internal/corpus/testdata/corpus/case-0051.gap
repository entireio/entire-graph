None of the calls to `café()` and `计算()` produce CALLS edges in any of the
Java, Go, JS, Python and Rust files (javaCaller, goCaller, jsCaller, caller,
rs_caller), although both callees are defined in the same file. Correct output
would show CALLS from each caller to its café and 计算.

check: lacks CALLS Python:u.py:function:caller -> Python:u.py:function:café
check: lacks CALLS Go:u.go:function:goCaller -> Go:u.go:function:café
check: lacks CALLS Rust:u.rs:function:rs_caller -> Rust:u.rs:function:café
