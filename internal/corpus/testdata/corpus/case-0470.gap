app/src/main.rs `use db::connect` and ws.rs `use wsdb::connect` refer to
renamed and workspace-inherited dependencies on the internal-storage package.
The output sends both calls to unresolved externals
(external:symbol:db::connect.connect and
external:symbol:wsdb::connect.connect) instead of storage/src/lib.rs connect.
The control crate using the plain package name does resolve. Correct output
would resolve renamed and inherited to storage connect.

check: shows CALLS Rust:app/src/main.rs:function:renamed -> external:symbol:db::connect.connect
check: shows CALLS Rust:app/src/ws.rs:function:inherited -> external:symbol:wsdb::connect.connect
check: lacks CALLS Rust:app/src/main.rs:function:renamed -> Rust:storage/src/lib.rs:function:connect
