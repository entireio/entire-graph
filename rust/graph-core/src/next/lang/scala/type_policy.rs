use super::*;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        runtime: Some("JVM"),
        nested: language == "Scala",
        compatible: Some(|_, to| family(&to.language) == "JVM"),
        ..Rules::default()
    }
}
