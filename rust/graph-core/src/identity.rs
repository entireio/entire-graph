//! The parser identity revisions. They live in internal/identity/revisions,
//! one file per language plus one core file, read by the Go host and by
//! build.rs. The opaque identity revision is derived from all of them the way
//! internal/identity derives it; both check internal/identity/testdata/derive.txt.
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

mod generated {
    include!(concat!(env!("OUT_DIR"), "/identity_revisions.rs"));
}

/// The core revision followed by 16 hex digits of a SHA-256 over the core
/// revision and each language's name and revision, in byte order of names.
pub(crate) fn derive(core: &str, languages: &[(&str, &str)]) -> String {
    let mut sorted = languages.to_vec();
    sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut hash = Sha256::new();
    hash.update(format!("core\0{core}\n"));
    for (name, revision) in sorted {
        hash.update(format!("{name}\0{revision}\n"));
    }
    let digest = hash.finalize();
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{core}-{hex}")
}

/// The identity revision this build reports in the stream header.
pub(crate) fn revision() -> &'static str {
    static REVISION: LazyLock<String> =
        LazyLock::new(|| derive(generated::CORE, generated::LANGUAGES));
    &REVISION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_matches_the_shared_vector() {
        let text = include_str!("../../../internal/identity/testdata/derive.txt");
        let (mut core, mut want, mut languages) = ("", "", Vec::new());
        for line in text
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let mut fields = line.splitn(3, ' ');
            match (fields.next(), fields.next(), fields.next()) {
                (Some("core"), Some(value), None) => core = value,
                (Some("want"), Some(value), None) => want = value,
                (Some("language"), Some(revision), Some(name)) => languages.push((name, revision)),
                _ => panic!("unexpected vector line {line:?}"),
            }
        }
        assert!(!want.is_empty());
        assert_eq!(derive(core, &languages), want);
    }

    #[test]
    fn revision_is_derived_from_the_shared_files() {
        assert!(!generated::LANGUAGES.is_empty());
        let value = revision();
        assert!(value.starts_with(&format!("{}-", generated::CORE)));
        assert!(value.len() <= 128 && !value.chars().any(char::is_control));
    }
}
