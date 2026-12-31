use super::*;

pub(in super::super) fn objc(input: &[u8]) -> Vec<u8> {
    let mut src = input.to_vec();
    for line in src.split_mut(|&b| b == b'\n') {
        if OBJC_AUDIT.is_match(super::super::trim(line)) {
            blank(line)
        }
    }
    src
}
