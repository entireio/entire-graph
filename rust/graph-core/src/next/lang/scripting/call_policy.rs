use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Lua" | "Perl" => Rules::validated(),
        _ => Rules::default(),
    }
}
