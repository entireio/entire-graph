use super::{Extent, FilePass, Names, Rules, Stage};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "MATLAB" => Rules {
            project: Some(Stage::Matlab),
            pass: FilePass::ProjectOnly,
            ..Rules::default()
        },
        "Julia" => Rules {
            extent: Extent::Bytes,
            names: Names::Julia,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
