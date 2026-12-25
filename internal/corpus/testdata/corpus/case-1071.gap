fn ext calls std::fs::read, which is the external standard library, but gets a
CALLS edge to the local src/fs.rs read function that is never imported. The
crate::, child-module and super::super paths in c1, c2 and c3 now resolve to
src/formatter.rs format_line.

check: shows CALLS Rust:src/main.rs:function:ext -> Rust:src/fs.rs:function:read
