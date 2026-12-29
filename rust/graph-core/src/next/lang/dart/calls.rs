use super::{Extent, Names, Rules, Sibling};

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        extent: Extent::Bytes,
        names: Names::Dart,
        methods: true,
        sibling: Sibling::Directory,
        ..Rules::default()
    }
}
