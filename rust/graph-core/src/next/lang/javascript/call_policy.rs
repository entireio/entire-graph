use super::*;

pub(super) fn rules(language: &str) -> Rules {
    let js = Rules {
        validate: Some(js_scopes::validate_calls),
        ..Rules::typed()
    };
    match language {
        "JavaScript" => js,
        "TypeScript" => Rules {
            needed: |src| IMPORT.is_match(src),
            collect,
            ..js
        },
        _ => Rules::default(),
    }
}

static IMPORT: std::sync::LazyLock<regex::bytes::Regex> =
    std::sync::LazyLock::new(|| regex::bytes::Regex::new(r"\b(?:require|import)\s*\(").unwrap());

fn collect(root: Node, src: &[u8], _: bool) -> Masks {
    let ranges = walk(root, |n, _, _| {
        matches!(n.ty(), b"comment" | b"string_fragment") && IMPORT.is_match(n.text(src))
    });
    (ranges, false)
}
