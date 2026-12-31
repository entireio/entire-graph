use super::Rules;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        literal: Some(|_| true),
        ..Rules::default()
    }
}
