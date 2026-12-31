use super::*;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        enabled: true,
        payload: Payload::Declared(|_| true),
        header: Some((b'[', b']')),
        decoration: Some(Accept::Annotations),
        ..Rules::default()
    }
}
