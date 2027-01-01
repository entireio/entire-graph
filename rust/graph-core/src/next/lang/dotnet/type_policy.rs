use super::*;

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "C#" | "F#" => Rules {
            runtime: Some(".NET"),
            nested: language == "C#",
            extension: if language == "C#" {
                Some(receiver)
            } else {
                None
            },
            compatible: Some(|_, to| matches!(to.language.as_str(), "C#" | "F#")),
            ..Rules::default()
        },
        "Visual Basic .NET" => Rules {
            runtime: Some(".NET"),
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

fn receiver(signature: &str) -> Option<&str> {
    if !signature.contains("static") {
        return None;
    }
    re!(r"\(\s*this\s+(?:(?:in|ref|out|scoped)\s+)*([A-Za-z_][A-Za-z0-9_.]*)")
        .captures(signature)?
        .get(1)
        .map(|m| m.as_str())
}
