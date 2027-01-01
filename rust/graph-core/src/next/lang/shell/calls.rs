use super::{FilePass, Rules};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Bash" | "Zsh" => Rules {
            augment: Some(augment),
            ..Rules::default()
        },
        "PowerShell" => Rules {
            pass: FilePass::PowerShell,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

pub(in crate::edges::bind) fn augment<'a>(
    block: &'a str,
    _: &'a mut String,
    names: &mut std::collections::BTreeMap<&'a str, bool>,
) {
    crate::edges::shell::scan(block, names, None);
}
