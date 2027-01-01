use super::{Extent, FilePass, Names, Rules};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "PHP" => Rules {
            file_scope: Some("namespace"),
            extent: Extent::Bytes,
            routes: true,
            names: Names::Namespaced,
            ..Rules::default()
        },
        "Blade" => Rules {
            pass: FilePass::Template,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
