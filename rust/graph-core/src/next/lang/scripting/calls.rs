use super::{Extent, Rules, Stage};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "GDScript" | "DreamMaker" => Rules::project(Stage::Scripts),
        // A table initializer runs at file scope and may share a source
        // line with function fields that have their own executable bodies.
        "Lua" => Rules {
            file_scope: Some("module"),
            extent: Extent::Members,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
