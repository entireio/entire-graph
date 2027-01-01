// The directory of `path`.
pub(super) fn zig_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

// Whether `path` lies in a directory named `std`, as every file of a Zig
// standard library does (`std/std.zig`, `std/mem.zig`, `std/os/linux.zig`).
pub(super) fn zig_std_file(path: &str) -> bool {
    path.starts_with("std/") || path.contains("/std/")
}
