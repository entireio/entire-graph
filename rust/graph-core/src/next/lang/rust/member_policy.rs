use super::*;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        enabled: true,
        import: Some(|pass, name, candidates| pass.rust_alias(name, candidates)),
        qualified: Some(|pass, path, leaf, candidates| pass.rust_type(path, leaf, candidates)),
        payload: Payload::Declared(|kind| matches!(kind, "struct" | "enum")),
        ..Rules::default()
    }
}
