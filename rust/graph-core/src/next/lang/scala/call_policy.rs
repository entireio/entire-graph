use super::*;

pub(super) fn rules(_: &str) -> Rules {
    // Parent-only files also supply declarations for linearization.
    Rules {
        needed: |_| true,
        ..Rules::default()
    }
}
