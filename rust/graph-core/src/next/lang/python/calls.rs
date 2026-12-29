use super::{Names, Recursion, Rules};

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        names: Names::Python,
        mask: Some(mask),
        stubs: Some(stubs),
        file_scope: Some("variable"),
        routes: true,
        recursion: Recursion::Direct,
        ..Rules::default()
    }
}

pub(in crate::edges::bind) fn stubs() -> &'static crate::next::pattern::Regex {
    re!(
        r"(?m)^[ \t\r]*(?:async[ \t]+)?def[ \t]+[A-Za-z_][A-Za-z0-9_]*[ \t]*\([^{}\n]*\)[ \t]*(?:->[^:\n]+)?:[ \t]*\.\.\.[ \t\r]*$"
    )
}

use crate::edges::python;
use std::collections::HashSet;
impl crate::edges::Calls<'_> {
    /// The names this Python file uses anywhere other than right before a
    /// call's `(`: an assignment, a value reference or an attribute
    /// access. Strings and comments are masked; computed once per file.
    pub(in crate::edges) fn python_values(&self) -> &HashSet<String> {
        self.py_values.get_or_init(|| {
            let masked = python::mask(&String::from_utf8_lossy(&self.source.content));
            let b = masked.as_bytes();
            let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
            let mut out = HashSet::new();
            let mut i = 0;
            while i < b.len() {
                if !word(b[i]) || b[i].is_ascii_digit() {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < b.len() && word(b[i]) {
                    i += 1;
                }
                let next = b[i..].iter().find(|c| !matches!(c, b' ' | b'\t'));
                if next != Some(&b'(') {
                    out.insert(String::from_utf8_lossy(&b[start..i]).into_owned());
                }
            }
            out
        })
    }
}

pub(in crate::edges::bind) fn mask(
    _: &crate::edges::Calls<'_>,
    block: &str,
    _: usize,
) -> Option<String> {
    Some(python::mask(block))
}
