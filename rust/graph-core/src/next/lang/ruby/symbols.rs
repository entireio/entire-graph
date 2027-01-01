use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        literal: (language == "Ruby").then_some(|kind| matches!(kind, "task" | "test")),
        ..Rules::default()
    }
}
