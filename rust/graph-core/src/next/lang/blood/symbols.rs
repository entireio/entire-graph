use super::Rules;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        literal: Some(|kind| matches!(kind, "test" | "namespace" | "impl")),
        ..Rules::default()
    }
}
