use super::{Backend, Extract};
use crate::syntax;

pub(super) const VERILOG: Backend = Backend::new(Extract::File(syntax::verilog::parse), false);
pub(super) const SYSTEMVERILOG: Backend =
    Backend::new(Extract::File(syntax::verilog::parse), false);
