//! Dynamic bindings share the same receiver index and source positions.
use super::*;
#[path = "../../../lang/scripting/perl_calls.rs"]
mod perl;
#[path = "../../../lang/php/dynamic_calls.rs"]
mod php;
#[path = "../../../lang/rust/path_calls.rs"]
mod rust_paths;
pub(super) use perl::perl_mask;
pub(in crate::edges) use php::php_mask;
pub(in crate::edges::full_calls) use php::php_properties;
