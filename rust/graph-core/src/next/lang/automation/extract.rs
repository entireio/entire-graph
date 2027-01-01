use super::{Backend, Extract};

pub(super) const GHERKIN: Backend =
    Backend::new(Extract::Text(crate::fallback::gherkin::parse), false);
pub(super) const ROBOT_FRAMEWORK: Backend = Backend::new(Extract::File(super::script), false);
