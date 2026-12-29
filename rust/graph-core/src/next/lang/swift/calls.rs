use super::Rules;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        methods: true,
        ..Rules::default()
    }
}
