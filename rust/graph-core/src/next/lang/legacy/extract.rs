use super::{Backend, Extract};

pub(super) const COBOL: Backend = Backend::new(Extract::File(crate::legacy::parse), false);
pub(super) const FORTRAN: Backend = Backend::new(Extract::File(crate::legacy::parse), false);
