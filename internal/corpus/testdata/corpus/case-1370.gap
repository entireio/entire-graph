`use super::*` inside `mod tests` in billing.rs refers to billing.rs itself,
but the output emits IMPORTS file:api/src/billing.rs -> file:api/src/main.rs,
an edge to the parent file that billing.rs does not import. That edge is wrong
and would not appear in correct output.

check: shows IMPORTS file:api/src/billing.rs -> file:api/src/main.rs
