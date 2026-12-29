use super::*;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        enabled: true,
        payload: Payload::Spans(|kind, text, start, out| {
            if kind == "enum" {
                swift_reads::enum_cases(text, start, out)
            }
        }),
        header: Some((b'<', b'>')),
        ..Rules::default()
    }
}
