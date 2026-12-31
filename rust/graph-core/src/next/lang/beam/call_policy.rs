use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Elixir" => Rules::validated(),
        _ => Rules::default(),
    }
}
