use super::{FilePass, Rules};

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        pass: FilePass::Pascal,
        ..Rules::default()
    }
}
