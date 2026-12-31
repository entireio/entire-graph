use super::{Extent, FilePass, Rules};

pub(super) fn rules(language: &str) -> Rules {
    match language {
        "Ruby" => Rules {
            mask: Some(mask),
            augment: Some(augment),
            extent: Extent::Tasks,
            routes: true,
            methods: true,
            ..Rules::default()
        },
        "Liquid" => Rules {
            pass: FilePass::Template,
            ..Rules::default()
        },
        _ => Rules::default(),
    }
}

pub(in crate::edges::bind) fn mask(
    _: &crate::edges::Calls<'_>,
    block: &str,
    _: usize,
) -> Option<String> {
    Some(crate::edges::ruby::mask(block))
}

pub(in crate::edges::bind) fn augment<'a>(
    block: &'a str,
    _: &'a mut String,
    names: &mut std::collections::BTreeMap<&'a str, bool>,
) {
    crate::edges::ruby::suffixes(block, names);
}
