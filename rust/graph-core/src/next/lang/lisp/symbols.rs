use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        literal: (language == "Common Lisp").then_some(|kind| matches!(kind, "package" | "system")),
        ..Rules::default()
    }
}
