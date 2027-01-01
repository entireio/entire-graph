use super::{Backend, Extract};
use crate::syntax;

pub(super) const QML: Backend = Backend::new(Extract::Text(syntax::qml::parse), false);
