Rust: CALLS Cache.new -> Cache.get is emitted although new() only builds a
struct and calls Vec::new(); it never calls get. Meanwhile top() calls
Cache::new() but there is no CALLS top -> Cache.new. Correct output would
reverse this.

check: shows CALLS Rust:src/lib.rs:method:Cache.new -> Rust:src/lib.rs:method:Cache.get
check: lacks CALLS Rust:src/lib.rs:function:top -> Rust:src/lib.rs:method:Cache.new
