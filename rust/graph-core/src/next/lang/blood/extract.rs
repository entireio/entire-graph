use super::{Backend, Extract};
use crate::syntax;

pub(super) const BLOOD: Backend = Backend::new(Extract::Text(syntax::blood::parse), false);
