In src/a.rs, a3 calls Helper::helper(), where Helper is not imported in a.rs,
and it still gets a CALLS edge to util.rs Helper.helper by name. a1 and a2,
which import Boxed, now resolve Boxed::make() through the import.

check: shows CALLS Rust:src/a.rs:function:a3 -> Rust:src/util.rs:method:Helper.helper
