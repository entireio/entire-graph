fn ext calls std::fs::read, which is the external standard library, but gets a
CALLS edge to the local src/fs.rs read function that is never imported.

check: shows CALLS Rust:src/main.rs:function:ext -> Rust:src/fs.rs:function:read
