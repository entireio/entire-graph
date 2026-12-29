use super::Rules;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        literal_overloads: Some(LITERALS),
        methods: true,
        ..Rules::default()
    }
}

use crate::edges::overloads::{default_type, Policy};

const LITERALS: Policy = Policy {
    string: None,
    number: |text| default_type(text, "Int", "Double", i64::MAX as u64),
    parameter: |param| {
        // A bare argument cannot bind a parameter with an external label.
        let (names, ty) = param.split_once(':')?;
        let mut words = names.split_whitespace();
        (words.next()? == "_" && words.next().is_some() && words.next().is_none())
            .then_some(ty.trim())
    },
};
