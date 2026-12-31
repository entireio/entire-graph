use super::{FilePass, Rules, Stage};

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        pass: FilePass::ProjectOnly,
        project: Some(Stage::Verilog),
        ..Rules::default()
    }
}
