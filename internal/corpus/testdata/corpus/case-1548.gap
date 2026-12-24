In tests/integ.rs, `mod common;` plus `use crate::common::setup` refers to
tests/common/mod.rs, yet IMPORTS file:tests/integ.rs is resolved to
src/common.rs and the call t -> setup is left as
external:symbol:crate::common::setup.setup. Correct output would import
tests/common/mod.rs and call Rust:tests/common/mod.rs:function:setup.
