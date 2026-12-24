Rust: lex() in src/lexical.rs imports crate::a::b::make (IMPORTS to src/a/b.rs
is resolved) and calls make(), but there is no CALLS lex -> make edge to
src/a/b.rs:function:make. Correct output would include that call.

check: lacks CALLS Rust:src/lexical.rs:function:lex -> Rust:src/a/b.rs:function:make
