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
            literal_overloads: Some(LITERALS),
            extent: Extent::Bytes,
            extensions: true,
            methods: true,
            ..Rules::default()
        },
        "Groovy" => Rules {
            fixed_calls: Some(crate::syntax::groovy::fixed_calls),
            methods: true,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

use crate::edges::overloads::{default_type, Policy};

const LITERALS: Policy = Policy {
    string: Some("String"),
    number: |text| default_type(text, "Int", "Double", i32::MAX as u64),
    parameter: |param| {
        let (name, ty) = param.split_once(':')?;
        (name.split_whitespace().count() == 1).then_some(ty.trim())
    },
};
