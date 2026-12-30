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
            fixed_calls: Some(kotlin_array_forward),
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

// Resolve a single-expression adapter only when the Kotlin standard
// library conversion and the sibling signature agree on the element type.
// Two overloads with the same name have distinct identities.
fn kotlin_array_forward<'a>(
    file: &crate::model::File,
    from: &crate::model::Symbol,
    name: &str,
    block: &str,
    candidates: &[&'a crate::model::Symbol],
) -> Option<Vec<(&'a crate::model::Symbol, usize)>> {
    if from.name != name
        || from.container_id.is_empty()
        || candidates.len() != 2
        || candidates
            .iter()
            .any(|s| s.kind != "method" || s.container_id != from.container_id || s.local)
    {
        return None;
    }
    let to = candidates.iter().find(|s| s.id != from.id)?;
    let (head, expr) = block.split_once('=')?;
    let expression = expr.trim().trim_end_matches(';');
    let (caller, args) = expression.split_once('(')?;
    if caller.trim() != name {
        return None;
    }
    let arg = args.strip_suffix(')')?.trim();
    let (receiver, conversion) = arg.split_once('.')?;
    if !matches!(conversion, "asList()" | "toList()") {
        return None;
    }
    let array = re!(r"\bfun\s+(\w+)\s*\(\s*(\w+)\s*:\s*Array\s*<\s*(?:out\s+)?(\w+)\s*>\s*\)")
        .captures(head)?;
    let list =
        re!(r"\bfun\s+(\w+)\s*\(\s*\w+\s*:\s*List\s*<\s*(\w+)\s*>\s*\)").captures(&to.signature)?;
    if &array[1] != name || &array[2] != receiver || &list[1] != name || array[3] != list[2] {
        return None;
    }
    let selector = conversion.strip_suffix("()")?;
    if file
        .symbols
        .iter()
        .any(|s| s.name == selector || matches!(s.name.as_str(), "Array" | "List"))
        || std::str::from_utf8(&file.content)
            .ok()?
            .lines()
            .filter_map(|l| l.trim_start().strip_prefix("import "))
            .any(|path| {
                let imported = path
                    .trim()
                    .trim_end_matches(';')
                    .rsplit(['.', ' '])
                    .next()
                    .unwrap_or_default();
                !path.starts_with("kotlin.")
                    && (imported == selector || matches!(imported, "*" | "Array" | "List"))
            })
    {
        return None;
    }
    Some(vec![(
        *to,
        head.len() + 1 + expr.len() - expr.trim_start().len(),
    )])
}

#[test]
fn kotlin_array_delegation_requires_matching_sibling() {
    use crate::model::{File, Symbol};
    let method = |id: &str, sig: &str| Symbol {
        name: "send".into(),
        kind: "method".into(),
        id: id.into(),
        container_id: "Sender".into(),
        signature: sig.into(),
        ..Default::default()
    };
    let from = method("array", "fun send(xs: Array<out String>)");
    let to = method("list", "protected fun send(items: List<String>)");
    let mut file = File::default();
    let block = "fun send(xs: Array<out String>) = send(xs.asList())";
    for pair in [[&from, &to], [&to, &from]] {
        let chosen = kotlin_array_forward(&file, &from, "send", block, &pair).expect("forward");
        assert_eq!(chosen[0].0.id, "list");
        assert_eq!(&block[chosen[0].1..], "send(xs.asList())");
        for invalid in [
            "send(xs)",
            "send(other.asList())",
            "other.send(xs.asList())",
            "send(xs.asList()) + 1",
        ] {
            assert!(kotlin_array_forward(
                &file,
                &from,
                "send",
                &format!("{} = {invalid}", from.signature),
                &pair
            )
            .is_none());
        }
    }
    let wrong = method("other", "fun send(xs: List<Int>)");
    assert!(kotlin_array_forward(&file, &from, "send", block, &[&from, &wrong]).is_none());
    file.content = b"import custom.asList".to_vec();
    assert!(kotlin_array_forward(&file, &from, "send", block, &[&from, &to]).is_none());
}
