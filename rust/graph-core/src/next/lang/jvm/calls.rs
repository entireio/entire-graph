use super::{Extent, Rules};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Java" => Rules {
            java_receivers: true,
            routes: true,
            methods: true,
            ..Rules::default()
        },
        "Kotlin" => Rules {
            extent: Extent::Bytes,
            extensions: true,
            methods: true,
            ..Rules::default()
        },
        "Groovy" => Rules {
            methods: true,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}
