// The PHP grammar accepts legacy whitespace and masked comments around
// namespace separators. Never join separate identifiers or empty segments.
pub(in super::super) fn php_path(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let mut path = String::with_capacity(raw.len());
    for (i, segment) in raw.split('\\').enumerate() {
        if i == 0 && segment.is_empty() {
            continue;
        }
        let segment = segment.trim();
        if !re!(r"^[\p{L}_]\w*$").is_match(segment) {
            return None;
        }
        if i != 0 {
            path.push('\\');
        }
        path.push_str(segment);
    }
    (!path.is_empty()).then_some(path)
}
