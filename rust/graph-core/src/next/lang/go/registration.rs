use super::*;

// ServeMux patterns may have a method and host before the path. Explicit
// wildcards must occupy a whole segment, and catch-alls must be last.
pub(super) fn mux_path(pattern: &str) -> Option<&str> {
    if pattern.starts_with('/') {
        return Some(pattern);
    }
    let rest = if let Some((method, rest)) = pattern.split_once([' ', '\t']) {
        if method.is_empty() || !method.bytes().all(|c| c.is_ascii_uppercase()) {
            return None;
        }
        rest.trim_start_matches([' ', '\t'])
    } else {
        pattern
    };
    let (host, path) = rest.split_at(rest.find('/')?);
    if host.contains([' ', '\t', '{', '}']) || path.contains([' ', '\t']) || path.starts_with("//")
    {
        return None;
    }
    let mut segments = path.split('/').peekable();
    while let Some(segment) = segments.next() {
        if segment.contains(['{', '}'])
            && (!re!(r"^\{(?:[A-Za-z_][A-Za-z0-9_]*(?:\.\.\.)?|\$)\}$").is_match(segment)
                || (segments.peek().is_some() && (segment == "{$}" || segment.ends_with("...}"))))
        {
            return None;
        }
    }
    Some(path)
}
