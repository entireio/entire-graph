use super::Rules;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        byte_owners: true,
        ..Rules::default()
    }
}
