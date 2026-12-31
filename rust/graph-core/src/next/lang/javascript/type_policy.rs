use super::*;

pub(super) fn rules(language: &str) -> Rules {
    if !js(language) {
        return Rules::default();
    }
    Rules {
        runtime: Some("JavaScript"),
        result: if matches!(language, "JavaScript" | "TypeScript") {
            ResultStyle::Annotation
        } else {
            ResultStyle::Prefix
        },
        compatible: Some(|_, to| js(&to.language)),
        ..Rules::default()
    }
}
