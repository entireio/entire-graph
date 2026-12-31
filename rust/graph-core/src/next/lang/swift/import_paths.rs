use super::*;

pub(super) fn swift_target(path: &str) -> Option<&str> {
    let mut parts = directory(path).split('/');
    parts.find(|s| matches!(*s, "Sources" | "Tests"))?;
    parts.next()
}
