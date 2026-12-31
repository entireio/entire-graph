use super::{Extent, Names, Rules};

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        extent: Extent::Tasks,
        names: Names::Zig,
        mask: Some(mask),
        ..Rules::default()
    }
}

pub(in crate::edges::bind) fn mask(
    calls: &crate::edges::Calls<'_>,
    block: &str,
    offset: usize,
) -> Option<String> {
    calls.zig_mask(block, offset)
}
