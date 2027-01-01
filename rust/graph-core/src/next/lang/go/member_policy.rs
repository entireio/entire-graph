use super::*;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        enabled: true,
        reads: Reads::Package,
        constant: Some(|file, s| {
            s.container_id.is_empty() && declaration_prefix(file, s).is_some()
        }),
        declared_fields: true,
        ..Rules::default()
    }
}
