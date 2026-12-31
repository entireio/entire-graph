use super::{Rules, Stage};

pub(super) fn rules(language: &str) -> Rules {
    if language == "Robot Framework" {
        Rules::project(Stage::Scripts)
    } else {
        Rules::default()
    }
}
