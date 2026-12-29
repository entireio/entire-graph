use super::{Backend, Extract};

pub(super) const YAML: Backend = Backend::new(
    Extract::File(|f| crate::yaml::parse(&f.path, &f.language, &f.content)),
    false,
);

pub(crate) fn validate_yaml(path: &str, src: &[u8], masked: &[u8]) -> crate::model::Parsed {
    use crate::syntax::{parse_masked, tree_sitter_yaml, Language, ParseMode, Stages};
    parse_masked(
        path,
        src,
        (masked.into(), None),
        (
            Language::Yaml,
            unsafe { tree_sitter_yaml() },
            &Stages::DIAGNOSTICS,
        ),
        0,
        ParseMode::Source,
        None,
    )
}
