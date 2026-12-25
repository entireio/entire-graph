In ctl/src/lib.rs, `a()` calls internal_storage::connect(), the dependency path
../storage. The output now links a to storage/src/lib.rs connect, but a also
keeps a CALLS edge to cache/src/lib.rs connect: the file's `use cache::connect`
binding matches the final segment of the qualified call. Correct output would
link only b and c to cache connect.

check: shows CALLS Rust:ctl/src/lib.rs:function:a -> Rust:cache/src/lib.rs:function:connect
