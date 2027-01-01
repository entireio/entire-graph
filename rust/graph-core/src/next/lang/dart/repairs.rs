use super::*;

pub(super) fn mask(_: Node, _: &[u8], masked: &mut [u8]) {
    super::mask::dart_patterns(masked);
}
