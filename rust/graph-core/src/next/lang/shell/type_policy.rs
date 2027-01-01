use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Bash" | "Zsh" => Rules {
            compatible: Some(|_, to| matches!(to.language.as_str(), "Bash" | "Zsh")),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
