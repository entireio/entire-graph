use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        partial_types: matches!(language, "C#" | "F#"),
        ..Rules::default()
    }
}
