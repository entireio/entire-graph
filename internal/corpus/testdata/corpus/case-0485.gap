app main.rs `use db::connect` and ws.rs `use wsdb::connect` use a renamed path
dependency and a workspace-inherited dependency on the internal-storage
package. Both calls are recorded as external symbols
(external:symbol:db::connect.connect and
external:symbol:wsdb::connect.connect). Only the control crate with the plain
package name resolves to src-tauri/storage/src/lib.rs connect. Correct output
would resolve renamed and inherited to that storage connect.

check: shows CALLS Rust:src-tauri/app/src/main.rs:function:renamed -> external:symbol:db::connect.connect
check: shows CALLS Rust:src-tauri/app/src/ws.rs:function:inherited -> external:symbol:wsdb::connect.connect
check: lacks CALLS Rust:src-tauri/app/src/main.rs:function:renamed -> Rust:src-tauri/storage/src/lib.rs:function:connect
