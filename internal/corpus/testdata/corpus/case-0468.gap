The output is missing a resolvable call. ctl/src/lib.rs only_storage()
calls internal_storage::connect() with a path dependency on storage, but has
no CALLS edge to storage connect (via_use does resolve).

check: lacks CALLS Rust:ctl/src/lib.rs:function:only_storage -> Rust:storage/src/lib.rs:function:connect
