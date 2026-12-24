The output is missing several resolvable calls. ctl/src/lib.rs only_storage()
calls internal_storage::connect() with a path dependency on storage, but has
no CALLS edge to storage connect (via_use does resolve). mono/src/lib.rs
declares `mod x; mod y;` and calls x::open() and y::open(), but m and n have
no CALLS edges to mono/src/x.rs open and mono/src/y.rs open respectively.
