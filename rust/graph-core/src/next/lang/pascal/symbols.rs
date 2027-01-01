use super::Rules;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        fold_names: true,
        ..Rules::default()
    }
}
