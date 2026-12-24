manager.rs imports crate::other::Foo and run() calls Foo::build(), but no
CALLS edge from run to build exists. The only calls recorded are run -> helper
and run -> Foo.go. Correct output would include CALLS run -> other.rs
Foo.build, which the import disambiguates from types.rs Foo.build.

check: lacks CALLS Rust:src/manager.rs:function:run -> Rust:src/other.rs:method:Foo.build
