In src/b.rs there is no import of the local Vec or Option, so Vec<u8> and
Option<u8> refer to the std prelude types. Yet PARAM_TYPE, RETURNS_TYPE and
USES_TYPE edges link user to the local structs Vec and Option in src/a.rs,
which is a wrong-target resolution.

check: shows PARAM_TYPE Rust:src/b.rs:function:user -> Rust:src/a.rs:struct:Option
check: shows RETURNS_TYPE Rust:src/b.rs:function:user -> Rust:src/a.rs:struct:Vec
check: shows USES_TYPE Rust:src/b.rs:function:user -> Rust:src/a.rs:struct:Vec
