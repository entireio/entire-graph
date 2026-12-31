use super::*;

pub(super) fn rules(language: &str) -> Rules {
    let common = Rules {
        enabled: true,
        header: Some((b'<', b'>')),
        decoration: Some(Accept::Annotations),
        body: Some(jvm_reads::class_literals),
        ..Rules::default()
    };
    match language {
        "Java" => Rules {
            reads: Reads::StaticImport,
            constant: Some(|file, s| {
                s.kind == "field"
                    && declaration_prefix(file, s)
                        .is_some_and(|text| modifier(text, "static") && modifier(text, "final"))
            }),
            declared_fields: true,
            whole_path: true,
            accept_annotation: Some(|name, _| name != "interface"),
            ..common
        },
        "Kotlin" => Rules {
            import: Some(|pass, name, candidates| pass.kotlin_import(name, candidates)),
            body: Some(jvm_reads::kotlin_literals),
            ..common
        },
        "Groovy" => common,
        _ => Rules::default(),
    }
}
