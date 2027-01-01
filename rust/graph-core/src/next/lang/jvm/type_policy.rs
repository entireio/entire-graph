use super::*;

pub(super) fn rules(language: &str) -> Rules {
    let mut r = Rules {
        runtime: Some("JVM"),
        nested: language == "Java",
        compatible: Some(|_, to| family(&to.language) == "JVM"),
        ..Rules::default()
    };
    if language == "Kotlin" {
        r.result = ResultStyle::Annotation;
        r.extension = Some(receiver);
        r.scoped_receiver = true;
    }
    r
}

impl type_imports::Index<'_> {
    // An annotation element may return String or String[]. A namesake in
    // another package is not a candidate for the implicit java.lang import.
    // The caller has already honored explicit bindings and local types.
    pub(in super::super) fn java_annotation_string(&self, method: &Symbol, spelling: &str) -> bool {
        spelling == "String"
            && method.language == "Java"
            && method.kind == "method"
            && self
                .java_annotations
                .values()
                .flatten()
                .any(|a| a.id == method.container_id)
    }
}

fn receiver(signature: &str) -> Option<&str> {
    re!(r"\b(?:fun|val|var)\s+(?:<[^>]*>\s*)?([A-Za-z_][A-Za-z0-9_.]*(?:<[^>]*>)?)\s*\.\s*[A-Za-z_]\w*")
    .captures(signature)?.get(1).map(|m|m.as_str())
}
