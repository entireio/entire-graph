`use super::*` inside the inline `mod inline` of core.rs refers to core.rs
itself, but the output emits IMPORTS file:src/core.rs -> file:src/lib.rs.
core.rs does not import its parent file there, so this edge is wrong. Correct
output would not have that IMPORTS edge.

check: shows IMPORTS file:src/core.rs -> file:src/lib.rs
