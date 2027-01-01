//! Robot keyword lookup includes transitive Resource imports only.
use super::*;
pub(super) fn unclassified(data: &[u8], size: usize) -> bool {
    let source = String::from_utf8_lossy(data);
    let source = source.trim_start_matches('\u{feff}');
    let section = re!(r"(?im)^[ \t]*\|?[ \t]*\*{3,}[ \t]*(?:settings?|variables?|keywords?|comments?|test cases?|tasks?)[ \t]*\*{3,}[ \t]*(?:\||#|\r?$)").is_match(source);
    !section
        && (data.len() == size
            || source
                .lines()
                .map(str::trim)
                .any(|line| !line.is_empty() && !line.starts_with('#')))
}
pub(super) fn keyword(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && *c != '_')
        .collect::<String>()
        .to_lowercase()
}
pub(super) fn resources<'a>(file: &File, parsed: &Scan, files: &Files<'a>) -> Vec<&'a str> {
    let path = file.path.as_str();
    parsed
        .resources
        .iter()
        .filter_map(|&idx| {
            let target = import_path(path, &parsed.imports[idx].0)?;
            let resource = files.get(target.as_str()).copied()?;
            (resource.language == file.language && !resource.skip).then_some(resource.path.as_str())
        })
        .collect()
}

pub(super) fn matches_owner(s: &Symbol, owner: &str, linked: bool) -> bool {
    let base = s.file_path.rsplit('/').next().unwrap_or_default();
    let stem = base.rsplit_once('.').map_or(base, |p| p.0);

    linked && keyword(stem) == keyword(owner)
}
