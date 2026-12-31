use super::*;

pub(super) fn rules(language: &str) -> Rules {
    if language != "C++" {
        return Rules::default();
    }
    Rules {
        enabled: true,
        header: Some((b'<', b'>')),
        ..Rules::default()
    }
}
