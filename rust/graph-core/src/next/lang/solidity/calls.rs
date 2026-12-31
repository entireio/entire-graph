use super::{Rules, Stage};

pub(super) fn rules(_: &str) -> Rules {
    Rules::project(Stage::Solidity)
}
