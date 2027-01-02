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
    exported_name(candidate) == Some(candidate.name.as_str())
}

/// Objective-C can call a renamed class without seeing its Swift spelling.
pub(super) fn exported_name(candidate: &Symbol) -> Option<&str> {
    let mut rest = candidate.signature.trim_start();
    if candidate.signature.is_empty() {
        return Some(&candidate.name);
    }
    let mut members = false;
    while let Some(attribute) = rest.strip_prefix('@') {
        let n = attribute
            .find(|c| !identifier(c) && c != '.')
            .unwrap_or(attribute.len());
        let name = &attribute[..n];
        rest = attribute[n..].trim_start();
        if name.is_empty() || rest.starts_with('/') {
            return None;
        }
        if let Some(text) = rest.strip_prefix('(') {
            if !matches!(name, "available" | "objc") {
                return None;
            }
            let (args, remaining) = arguments(text)?;
            if name == "objc" {
                let selector = if candidate.kind == "class" {
                    args.trim()
                } else {
                    args.split(':').next()?.trim()
                };
                return (!selector.is_empty()
                    && !selector.as_bytes()[0].is_ascii_digit()
                    && selector.chars().all(identifier))
                .then_some(selector);
            }
            rest = remaining.trim_start();
        } else if name == "objcMembers" {
            // A later @objc(Name) can still rename the class.
            members = true;
        } else if name == "objc" {
            return Some(&candidate.name);
        }
    }
    if rest.starts_with('/') {
        return None;
    }
    if members {
        return Some(&candidate.name);
    }
    match candidate.kind.as_str() {
        "struct" | "enum" | "protocol" | "function" => false,
        "class" => candidate
            .signature
            .split_once("class ")
            .is_none_or(|(_, tail)| tail.contains(':')),
        _ => true,
    }
    .then_some(candidate.name.as_str())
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
            ("@objc(Ledger:) class Ledger: NSObject", false),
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
