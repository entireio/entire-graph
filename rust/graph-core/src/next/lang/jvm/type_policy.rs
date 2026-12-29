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

fn receiver(signature: &str) -> Option<&str> {
    re!(r"\b(?:fun|val|var)\s+(?:<[^>]*>\s*)?([A-Za-z_][A-Za-z0-9_.]*(?:<[^>]*>)?)\s*\.\s*[A-Za-z_]\w*")
    .captures(signature)?.get(1).map(|m|m.as_str())
}
