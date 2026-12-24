In tests/integ.rs, `mod common;` and `use crate::common::setup;` refer to
tests/common/mod.rs (crate root is the test file). The output has IMPORTS
file:tests/integ.rs -> file:src/common.rs and CALLS t ->
external:symbol:crate::common::setup.setup. Correct output would resolve the
import to tests/common/mod.rs and link t -> tests/common/mod.rs setup.
