use super::Rules;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        literal: Some(|kind| kind == "test"),
        ..Rules::default()
    }
}
