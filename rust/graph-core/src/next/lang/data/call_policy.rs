use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "SQL" => Rules {
            filter: Some(crate::syntax::sql::calls),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
