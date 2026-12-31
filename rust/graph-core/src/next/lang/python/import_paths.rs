use super::*;

pub(super) fn python_module_matches(
    file: &File,
    binding: &imports::Binding<'_>,
    s: &Symbol,
) -> bool {
    let base = stem(&s.file_path);
    let base = base.strip_suffix("/__init__").unwrap_or(base);
    binding.resolved.contains(s.file_path.as_str())
        || binding.raw.iter().any(|spec| {
            if spec.starts_with('.') {
                return binding.matches(&file.path, &s.file_path);
            }
            let suffix = spec.replace('.', "/");
            base.strip_suffix(&suffix)
                .is_some_and(|p| p.is_empty() || p.ends_with('/'))
        })
}
