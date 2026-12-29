use super::{Extent, FilePass, Rules};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "SQL" => Rules {
            extent: Extent::Bytes,
            pass: FilePass::Sql,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
