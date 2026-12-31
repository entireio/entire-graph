use super::{Rules, Stage};

pub(super) fn rules(language: &str) -> Rules {
    if language == "Markdown" {
        Rules::project(Stage::Markdown)
    } else {
        Rules::default()
    }
}
