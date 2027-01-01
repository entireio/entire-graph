use super::*;

pub(super) fn rules(language: &str) -> Rules {
    if language == "PHP" {
        Rules {
            result: ResultStyle::Annotation,
            namespace_separator: true,
            ..Rules::default()
        }
    } else {
        Rules::default()
    }
}
