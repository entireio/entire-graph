use super::Rules;

#[path = "labels.rs"]
mod labels;
pub(in crate::edges) use labels::select as swift_labels;

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        fixed_calls: Some(labels::fixed_calls),
        literal_overloads: Some(LITERALS),
        forwarded: Some(parameter),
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

fn parameter(text: &str) -> Option<(&str, &str)> {
    let (names, ty) = text.split_once(':')?;
    let mut words = names.split_whitespace();
    let label = words.next()?;
    let name = words.next().unwrap_or(label);
    let ty = ty.trim();
    (words.next().is_none() && matches!(ty, "Int" | "Double" | "Float" | "String" | "Bool"))
        .then_some((name, ty))
}

#[test]
fn swift_forwarded_parameter_overloads() {
    use crate::edges::overloads::select;
    let src = b"func rate(_ value: Double) -> Int { 2 }
func rate(_ value: Int) -> Int { 1 }
func quote(_ n: Int) -> Int { rate(n) }
func refund(n: Double) -> Int { return rate(n) }
func shadow(_ n: Double) -> Int { let n = 1; return rate(n) }
func mixed(_ n: Double) -> Int { rate(n) + rate(1) }
func expression(_ n: Int) -> Int { rate(n + 1) }";
    let file = crate::model::File {
        path: "Probe.swift".into(),
        language: "Swift".into(),
        content: src.to_vec(),
        ..Default::default()
    };
    let parsed = crate::syntax::parse(&file.path, "Swift", &file.content);
    let symbols = crate::symbols::records("local/test", &file, parsed.entities);
    for (caller, expected) in [
        ("quote", Some(2)),
        ("refund", Some(1)),
        ("shadow", None),
        ("mixed", None),
        ("expression", None),
    ] {
        let from = symbols.iter().find(|s| s.name == caller).unwrap();
        let targets = symbols.iter().filter(|s| s.name == "rate");
        let chosen = select(
            LITERALS,
            rules("Swift").forwarded,
            &file,
            from,
            "rate",
            targets,
        );
        assert_eq!(chosen.map(|s| s.target.start_line), expected, "{caller}");
    }
}
