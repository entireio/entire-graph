//! Identifiers and paths outside ASCII. Relation patterns are written with
//! ASCII letter ranges; `pattern` widens those ranges to the Unicode letters
//! they stand for, so a name such as `café_total` or `合计` is matched whole.
//! Import specifiers and file paths are compared in Normalization Form C, so
//! a file committed decomposed (as macOS file systems may name it) is found
//! by an import written composed, and the other way round.
use std::borrow::Cow;
use unicode_normalization::{is_nfc_quick, IsNormalized, UnicodeNormalization};

/// The text in Normalization Form C, borrowed when it already is.
pub(crate) fn nfc(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || is_nfc_quick(text.chars()) == IsNormalized::Yes {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    }
}

/// A letter from a script without case (CJK, Thai, Arabic and the like).
pub(crate) fn caseless(c: char) -> bool {
    !c.is_ascii() && c.is_alphabetic() && !c.is_uppercase() && !c.is_lowercase()
}

/// Whether a name starts the way a type name does in languages that tell
/// types from values by case alone: with a capital, or with a letter of a
/// script that has no case, which reads as either. Go is the exception and
/// does not use this: its spec exports only names that start with an
/// uppercase letter, so a caseless name there is unexported.
pub(crate) fn capitalised(name: impl AsRef<[u8]>) -> bool {
    let bytes = name.as_ref();
    let end = bytes.len().min(4);
    let first = (1..=end)
        .find_map(|n| std::str::from_utf8(&bytes[..n]).ok())
        .and_then(|s| s.chars().next());
    first.is_some_and(|c| c.is_uppercase() || caseless(c))
}

/// Widens the letter ranges of every bracket class in a regex pattern.
/// `A-Z` also admits upper- and titlecase letters and letters of scripts
/// without case, and `a-z` every letter that is not upper- or titlecase, so a
/// caseless name (CJK, Thai and the like) reads as either, like the ASCII
/// twin of whichever pattern asks: a type pattern takes it as a type name, a
/// value pattern as a value name. A
/// class that admits letters and ASCII digits, which continues a name, also
/// admits combining marks and other decimal digits. A negated class is left
/// as it is: it delimits or replaces text (slugs, separators, names built for
/// IDs), and widening it would change what existing names are made of. Once
/// a class is widened, an ASCII word boundary `(?-u:\b)` becomes a Unicode
/// one, so a name that starts with a non-ASCII letter still has a boundary.
/// Patterns that turn Unicode off are returned unchanged.
pub(crate) fn pattern(p: &str) -> Cow<'_, str> {
    widen(p, true)
}

/// `pattern` for Go relation patterns, whose `A-Z` means an exported name:
/// the Go spec exports only names that start with an uppercase letter, so a
/// caseless name is not admitted there and reads as a lowercase twin.
pub(crate) fn go_pattern(p: &str) -> Cow<'_, str> {
    widen(p, false)
}

fn widen(p: &str, caseless_capitals: bool) -> Cow<'_, str> {
    if unicode_off(p) || !(p.contains("A-Z") || p.contains("a-z")) {
        return Cow::Borrowed(p);
    }
    let mut out = String::with_capacity(p.len() + 64);
    let mut chars = p.char_indices().peekable();
    // Where the members of the open bracket class begin in `out`, and
    // whether the class is negated.
    let mut class: Option<(usize, bool)> = None;
    let mut widened = false;
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                if let Some((_, next)) = chars.next() {
                    out.push(next);
                }
            }
            '[' if class.is_none() => {
                out.push(c);
                // A leading '^' negates; a leading ']' or '-' is a literal.
                let negated = chars.peek().is_some_and(|&(_, n)| n == '^');
                for lead in ['^', ']', '-'] {
                    if chars.peek().is_some_and(|&(_, n)| n == lead) {
                        out.push(lead);
                        chars.next();
                    }
                }
                class = Some((out.len(), negated));
            }
            '[' if p[i..].starts_with("[:") => {
                // A POSIX class inside a bracket class.
                let end = p[i..].find(":]").map_or(p.len(), |e| i + e + 2);
                out.push_str(&p[i..end]);
                while chars.peek().is_some_and(|&(j, _)| j < end) {
                    chars.next();
                }
            }
            ']' if class.is_some() => {
                let Some((start, negated)) = class.take() else {
                    out.push(c);
                    continue;
                };
                if negated {
                    out.push(c);
                    continue;
                }
                let members = &out[start..];
                let upper = members.contains("A-Z");
                let lower = members.contains("a-z");
                let digits = members.contains("0-9");
                // Insert before the members, where no range can absorb them.
                let mut extra = String::new();
                if upper {
                    extra.push_str(if caseless_capitals {
                        r"\p{Lu}\p{Lt}\p{Lo}"
                    } else {
                        r"\p{Lu}\p{Lt}"
                    });
                }
                if lower {
                    extra.push_str(r"\p{Ll}\p{Lm}\p{Lo}\p{Nl}");
                }
                if (upper || lower) && digits {
                    extra.push_str(r"\p{M}\p{Nd}");
                }
                widened |= !extra.is_empty();
                out.insert_str(start, &extra);
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    if !widened {
        return Cow::Borrowed(p);
    }
    Cow::Owned(out.replace(r"(?-u:\b)", r"\b"))
}

// A flag group such as `(?-u)` or `(?m-u:` that clears the Unicode flag.
// An ASCII word boundary, `(?-u:\b)`, leaves the classes around it alone.
fn unicode_off(p: &str) -> bool {
    p.match_indices("(?").any(|(i, _)| {
        if p[i..].starts_with(r"(?-u:\b)") {
            return false;
        }
        let flags = &p[i + 2..];
        let flags = &flags[..flags.find([')', ':']).unwrap_or(flags.len())];
        flags
            .split_once('-')
            .is_some_and(|(_, off)| off.contains('u'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letter_ranges_admit_unicode_letters() {
        let start = regex::Regex::new(&pattern(r"^[A-Za-z_][A-Za-z0-9_]*$")).unwrap();
        for name in [
            "cafe_total",
            "café_total",
            "cafe\u{301}_total",
            "合计",
            "Écran",
            "заказ",
        ] {
            assert!(start.is_match(name), "{name}");
        }
        for name in ["1abc", "a-b", "a b", "→x"] {
            assert!(!start.is_match(name), "{name}");
        }
        let upper = regex::Regex::new(&pattern(r"^[A-Z]\w*$")).unwrap();
        assert!(upper.is_match("Écran") && upper.is_match("合计"));
        assert!(!upper.is_match("écran"));
        let go = regex::Regex::new(&go_pattern(r"^[A-Z]\w*$")).unwrap();
        assert!(go.is_match("Écran") && !go.is_match("合计") && !go.is_match("écran"));
        let lower = regex::Regex::new(&pattern(r"^[a-z_]\w*$")).unwrap();
        assert!(lower.is_match("écran") && lower.is_match("合计"));
        assert!(!lower.is_match("Écran"));
        let bounded = regex::Regex::new(&pattern(r"(?-u:\b)return ([A-Za-z_]\w*)\(")).unwrap();
        assert_eq!(&bounded.captures("return 合计()").unwrap()[1], "合计");
        let assigned = regex::Regex::new(&pattern(r"(?m)(?-u:\b)\$?([A-Za-z_]\w*)\s*:?=")).unwrap();
        assert_eq!(&assigned.captures("  合计 = f()").unwrap()[1], "合计");
    }

    #[test]
    fn caseless_letters_read_as_capitalised() {
        for name in [
            "Ecran",
            "\u{c9}cran",
            "\u{753b}\u{9762}",
            "\u{e01}\u{e32}",
            "\u{1c4}x",
        ] {
            assert!(capitalised(name), "{name}");
        }
        for name in ["ecran", "\u{e9}cran", "_x", "1x", "", "$x"] {
            assert!(!capitalised(name), "{name}");
        }
        assert!(capitalised("\u{753b}".as_bytes()));
    }

    #[test]
    fn nfc_composes_decomposed_text() {
        let decomposed = format!("cafe{}_mod/a.py", '\u{301}');
        assert_eq!(nfc(&decomposed), "caf\u{e9}_mod/a.py");
        assert!(matches!(nfc("caf\u{e9}_mod"), Cow::Borrowed(_)));
        assert!(matches!(nfc("cafe_mod"), Cow::Borrowed(_)));
    }

    #[test]
    fn patterns_without_letter_ranges_or_unicode_are_unchanged() {
        for p in [
            r"\bfoo\(",
            r"(?-u)\b[A-Za-z_]\w*",
            r"(?m-u)^[A-Za-z_]\w*",
            r"x(?s-u:[a-z])",
            r"[0-9a-fA-F]+",
            r"\[A-Z\]",
            r"[[:alpha:]]+",
            // Negated classes delimit or replace text and keep their meaning.
            r"[^A-Za-z0-9_.:/-]+",
            r"^[^A-Za-z0-9_]+$",
            r"(?-u:\b)[^a-z]",
        ] {
            assert_eq!(pattern(p), p, "{p}");
        }
        assert_eq!(pattern(r"[]A-Z]"), r"[]\p{Lu}\p{Lt}\p{Lo}A-Z]");
        assert_eq!(pattern(r"[-A-Z]"), r"[-\p{Lu}\p{Lt}\p{Lo}A-Z]");
        assert_eq!(
            pattern(r"[^A-Z-][a-z]"),
            r"[^A-Z-][\p{Ll}\p{Lm}\p{Lo}\p{Nl}a-z]"
        );
        assert_eq!(
            pattern(r"(?-u:\b)[a-z]"),
            r"\b[\p{Ll}\p{Lm}\p{Lo}\p{Nl}a-z]"
        );
        assert_eq!(
            pattern(r"[[:digit:]A-Z]"),
            r"[\p{Lu}\p{Lt}\p{Lo}[:digit:]A-Z]"
        );
        assert_eq!(pattern(r"\[[A-Z]"), r"\[[\p{Lu}\p{Lt}\p{Lo}A-Z]");
    }

    // Every re! literal is compiled lazily, so a widened pattern that the
    // regex crate rejects would only fail when its file is first analysed.
    #[test]
    fn every_widened_relation_pattern_compiles() {
        fn literals(code: &str, out: &mut Vec<String>) {
            let mut rest = code;
            while let Some(at) = rest.find("re!(") {
                rest = rest[at + 4..].trim_start();
                let Some(raw) = rest.strip_prefix('r') else {
                    continue;
                };
                let hashes = raw.len() - raw.trim_start_matches('#').len();
                let close = format!("\"{}", "#".repeat(hashes));
                let body = &raw[hashes + 1..];
                if let Some(end) = body.find(&close) {
                    out.push(body[..end].to_owned());
                }
            }
        }
        let mut patterns = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    literals(&std::fs::read_to_string(&path).unwrap(), &mut patterns);
                }
            }
        }
        assert!(
            patterns.len() > 400,
            "found only {} patterns",
            patterns.len()
        );
        let mut widened = 0;
        for p in &patterns {
            let wide = pattern(p);
            widened += usize::from(wide != p.as_str());
            if let Err(err) = regex::Regex::new(&wide) {
                panic!("{p}\n=> {wide}\n{err}");
            }
        }
        assert!(widened > 100, "widened only {widened} patterns");
    }
}
