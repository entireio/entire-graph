//! Objective-C name resolution sees the declarations exported by Swift.
use super::Symbol;

fn identifier(c: char) -> bool {
    c == '_' || c.is_ascii_alphanumeric()
}

fn arguments(text: &str) -> Option<(&str, &str)> {
    let mut depth = 1;
    let mut quoted = false;
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\n' | '\r' => return None,
            '\\' if quoted => {
                chars.next()?;
            }
            '"' => {
                if !quoted && text[i..].starts_with("\"\"\"") {
                    return None;
                }
                quoted = !quoted;
            }
            _ if quoted => (),
            '#' => return None,
            '/' if text[i..].starts_with("//") || text[i..].starts_with("/*") => return None,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[..i], &text[i + 1..]));
                }
            }
            _ => (),
        }
    }
    None
}

pub(super) fn visible(candidate: &Symbol) -> bool {
    let mut rest = candidate.signature.trim_start();
    if candidate.signature.is_empty() {
        return true;
    }
    while let Some(attribute) = rest.strip_prefix('@') {
        let n = attribute
            .find(|c| !identifier(c) && c != '.')
            .unwrap_or(attribute.len());
        let name = &attribute[..n];
        rest = attribute[n..].trim_start();
        if name.is_empty() || rest.starts_with('/') {
            return false;
        }
        if let Some(text) = rest.strip_prefix('(') {
            if !matches!(name, "available" | "objc") {
                return false;
            }
            let Some((args, remaining)) = arguments(text) else {
                return false;
            };
            if name == "objc" {
                let selector = args.split(':').next().unwrap_or("").trim();
                return selector == candidate.name
                    && !selector.is_empty()
                    && !selector.as_bytes()[0].is_ascii_digit()
                    && selector.chars().all(identifier);
            }
            rest = remaining.trim_start();
        } else if matches!(name, "objc" | "objcMembers") {
            return true;
        }
    }
    if rest.starts_with('/') {
        return false;
    }
    match candidate.kind.as_str() {
        "struct" | "enum" | "protocol" | "function" => false,
        "class" => candidate
            .signature
            .split_once("class ")
            .is_none_or(|(_, tail)| tail.contains(':')),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exported_swift_names_are_visible() {
        for (signature, exposed) in [
            ("class Ledger", false),
            ("class Ledger: NSObject", true),
            (
                "@available(iOS 15, *) @objc(Ledger) class Ledger: NSObject",
                true,
            ),
            ("@objc(Other) class Ledger: NSObject", false),
            ("@objc(2Ledger) class Ledger: NSObject", false),
            (
                "@available(*, message: \")\") @objcMembers class Ledger",
                true,
            ),
            ("@unknown(x) @objc class Ledger: NSObject", false),
        ] {
            let candidate = Symbol {
                name: "Ledger".into(),
                kind: "class".into(),
                signature: signature.into(),
                ..Default::default()
            };
            assert_eq!(visible(&candidate), exposed, "{signature}");
        }
    }
}
