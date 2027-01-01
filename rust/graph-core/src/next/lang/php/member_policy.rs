use super::*;

pub(super) fn rules(language: &str) -> Rules {
    if language != "PHP" {
        return Rules::default();
    }
    Rules {
        enabled: true,
        reads: Reads::StaticOnly,
        // An enum case may be a field without a const prefix.
        constant: Some(|file, s| {
            !s.container_id.is_empty()
                && (s.kind == "field"
                    || declaration_prefix(file, s).is_some_and(|text| modifier(text, "const")))
        }),
        mask: Some(|_, text| imports::php_code(text)),
        namespaced: true,
        payload: Payload::Spans(|_, text, start, out| php_reads::properties(text, start, out)),
        decoration: Some(Accept::Types),
        decoration_line: Some(|| re!(r"^\s*(?:#\[[^\[\]]*\]\s*)+$")),
        attributes: Some(php_reads::attributes),
        body: Some(php_reads::type_operators),
        ..Rules::default()
    }
}
