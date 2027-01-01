use super::{Backend, Extract};
use crate::syntax;

pub(super) const SOLIDITY: Backend = Backend::new(Extract::Text(syntax::solidity::parse), false);
