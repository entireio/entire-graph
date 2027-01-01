use super::{Backend, Extract};

pub(super) const PASCAL: Backend = Backend::new(Extract::Text(crate::pascal::parse), false);
