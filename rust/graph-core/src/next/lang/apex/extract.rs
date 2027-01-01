use super::{Backend, Extract};
use crate::syntax;

pub(super) const APEX: Backend = Backend::new(Extract::Text(syntax::apex::parse), false);
