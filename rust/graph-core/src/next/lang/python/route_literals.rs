use super::*;

// Runtime imports and route declarations share the same static string
// evaluator. Only interpolate identifiers with known nonempty constants.
pub(super) fn python_f_string(s: &str, values: &Values) -> Option<String> {
    let prefix = match s.as_bytes() {
        [b'f' | b'F', b'r' | b'R', ..] | [b'r' | b'R', b'f' | b'F', ..] => 2,
        [b'f' | b'F', ..] => 1,
        _ => return None,
    };
    let quote = *s.as_bytes().get(prefix)?;
    if !matches!(quote, b'\'' | b'"') || !s.ends_with(quote as char) {
        return None;
    }
    let body = s.get(prefix + 1..s.len() - 1)?;
    let result =
        re!(r"\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}").replace_all(body, |c: &regex::Captures| {
            values
                .get(&c[1])
                .filter(|v| !v.is_empty())
                .cloned()
                .unwrap_or_else(|| c[0].to_owned())
        });
    (!result.contains(['{', '}'])).then(|| result.into_owned())
}
