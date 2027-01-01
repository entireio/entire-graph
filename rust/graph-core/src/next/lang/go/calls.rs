use super::{FilePass, Recursion, Rules, Sibling};

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        pass: FilePass::Go,
        file_scope: Some("variable"),
        routes: true,
        recursion: Recursion::Direct,
        sibling: Sibling::Package,
        ..Rules::default()
    }
}
