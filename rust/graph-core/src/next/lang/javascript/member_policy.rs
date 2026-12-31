use super::*;

pub(super) fn rules(language: &str) -> Rules {
    if !matches!(language, "JavaScript" | "TypeScript" | "Vue") {
        return Rules::default();
    }
    Rules {
        enabled: true,
        reads: Reads::Namespace,
        constant: Some(|file, s| {
            s.container_id.is_empty()
                && declaration_prefix(file, s).is_some_and(|text| modifier(text, "const"))
        }),
        mask: Some(javascript_reads::mask),
        import: Some(|pass, name, candidates| pass.script_import(name, candidates)),
        declared_fields: true,
        header: (language == "TypeScript").then_some((b'<', b'>')),
        decoration: (language != "Vue").then_some(Accept::Decorators),
        ..Rules::default()
    }
}
