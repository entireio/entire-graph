use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "C#" => Rules::typed(),
        _ => Rules::default(),
    }
}
