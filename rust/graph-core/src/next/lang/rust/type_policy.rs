use super::*;

pub(super) fn rules(_language: &str) -> Rules {
    Rules {
        result: ResultStyle::Suffix,
        ..Rules::default()
    }
}
