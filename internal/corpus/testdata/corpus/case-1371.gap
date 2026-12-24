`use super::*` inside `mod tests` in billing.rs refers to billing.rs itself,
but the output emits IMPORTS file:src/billing.rs -> file:src/main.rs. main.rs
only declares `mod billing`; billing.rs does not import it, so the edge is
spurious and would not appear in correct output.

check: shows IMPORTS file:src/billing.rs -> file:src/main.rs
