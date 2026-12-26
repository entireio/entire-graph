Associated-function calls to locally defined types are missing: make_baz calls
Baz::new(), chain calls Foo::new(), and Foo.me calls Self::new(), but there
are no CALLS edges to Baz.new or Foo.new. Only chain_free -> make_baz and the
.bar() calls are present. Correct output would include CALLS make_baz ->
Baz.new and chain -> Foo.new.

check: lacks CALLS Rust:src/lib.rs:function:make_baz -> Rust:src/lib.rs:method:Baz.new
check: lacks CALLS Rust:src/lib.rs:function:chain -> Rust:src/lib.rs:method:Foo.new
