use super::{Extent, Rules, Stage};

pub(super) fn rules(language: &str) -> Rules {
    if language == "Common Lisp" {
        Rules::project(Stage::Scripts)
    } else {
        Rules {
            extent: Extent::Bytes,
            ..Rules::default()
        }
    }
}
