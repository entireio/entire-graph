use super::*;

pub(super) fn rules(language: &str) -> Rules {
    if language != "C#" {
        return Rules::default();
    }
    Rules {
        enabled: true,
        reads: Reads::Enclosing,
        constant: Some(|file, s| {
            s.kind == "field"
                && declaration_prefix(file, s).is_some_and(|text| {
                    modifier(text, "const")
                        || modifier(text, "static") && modifier(text, "readonly")
                })
        }),
        whole_path: true,
        declared_fields: true,
        header: Some((b'<', b'>')),
        decoration: Some(Accept::Types),
        decoration_line: Some(|| re!(r"^\s*(?:\[[^\[\]]*\]\s*)+$")),
        attributes: Some(dotnet_reads::attributes),
        suffix: Some("Attribute"),
        body: Some(dotnet_reads::type_arguments),
        ..Rules::default()
    }
}
