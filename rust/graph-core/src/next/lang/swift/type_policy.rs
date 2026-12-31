use super::*;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        nested: language == "Swift",
        compatible: Some(|_, to| matches!(to.language.as_str(), "Objective-C" | "C" | "C++")),
        ..Rules::default()
    }
}
