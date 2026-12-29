// Identifiers allow Unicode escapes. Quoted keys also allow hex escapes.
// An unsupported escape cannot establish a particular property.
pub(super) fn unescape_js_name(mut text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    while let Some((part, rest)) = text.split_once('\\') {
        out.push_str(part);
        let (hex, tail) = if let Some(rest) = rest.strip_prefix("u{") {
            rest.split_once('}')?
        } else if let Some(rest) = rest.strip_prefix('u') {
            rest.split_at_checked(4)?
        } else {
            rest.strip_prefix('x')?.split_at_checked(2)?
        };
        out.push(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?);
        text = tail;
    }
    out.push_str(text);
    Some(out)
}

// Numeric property names undergo ToPropertyKey. A string such as "01"
// already is a property key and must never be coerced to a number.
pub(super) fn numeric_js_key(text: &str) -> Option<String> {
    let digits = text.replace('_', "");
    let raw = digits.strip_suffix('n').unwrap_or(&digits);
    let integer = match raw.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some(u64::from_str_radix(&raw[2..], 16).ok()?),
        [b'0', b'o' | b'O', ..] => Some(u64::from_str_radix(&raw[2..], 8).ok()?),
        [b'0', b'b' | b'B', ..] => Some(u64::from_str_radix(&raw[2..], 2).ok()?),
        [b'0', _, ..] if raw.bytes().all(|b| matches!(b, b'0'..=b'7')) => {
            Some(u64::from_str_radix(raw, 8).ok()?)
        }
        _ => None,
    };
    if digits.ends_with('n') {
        return Some(integer.map_or_else(|| raw.to_owned(), |n| n.to_string()));
    }
    let number = match integer {
        Some(n) => n as f64,
        None => raw.parse::<f64>().ok()?,
    };
    Some(if number.is_infinite() {
        "Infinity".to_owned()
    } else if number >= 1e21 {
        format!("{number:e}").replace('e', "e+")
    } else if number != 0.0 && number < 1e-6 {
        format!("{number:e}")
    } else {
        number.to_string()
    })
}
