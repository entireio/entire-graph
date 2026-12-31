use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        headings: language == "Markdown",
        literal: (language == "Markdown").then_some(|_| true),
        ..Rules::default()
    }
}
