use super::*;

/// Return the first byte after the balanced argument list in masked source.
pub(super) fn after_args(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, b) in s.bytes().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

#[path = "../../../lang/jvm/fluent_calls.rs"]
mod java;
#[path = "../../../lang/ruby/local_calls.rs"]
mod ruby;
