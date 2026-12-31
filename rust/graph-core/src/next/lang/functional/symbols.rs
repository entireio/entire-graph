use super::Rules;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        omit_locals: language == "OCaml",
        ..Rules::default()
    }
}
