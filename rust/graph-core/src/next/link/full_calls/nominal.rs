//! Additional nominal bases in declaration headers. Drop balanced groups before
//! splitting a list: constructor arguments, generic constraints and type
//! arguments may themselves contain commas and colons.
use super::*;
#[path = "../../lang/c_family/nominal_bases.rs"]
mod c_family;
#[path = "../../lang/dart/nominal_bases.rs"]
mod dart;
#[path = "../../lang/scientific/nominal_bases.rs"]
mod scientific;

fn header(text: &str, preserve_calls: bool) -> String {
    let text = resolver::masked(text);
    let mut closers = Vec::new();
    let mut out = String::new();
    // The outer delimiter protects comparisons and nested commas.
    for ch in text.chars() {
        if closers.last() == Some(&ch) {
            closers.pop();
        } else if matches!(ch, '(' | '[')
            || (ch == '<' && matches!(closers.last(), None | Some('>')))
        {
            if preserve_calls && ch == '(' && closers.is_empty() {
                out.push_str("()");
            }
            closers.push(match ch {
                '(' => ')',
                '[' => ']',
                _ => '>',
            });
        } else if closers.is_empty() {
            out.push(ch);
        }
    }
    out
}

/// Each base with its relation kind: `Some(true)` extends, `Some(false)`
/// implements, and `None` leaves the choice to the resolved target.
pub(super) fn bases(symbol: &Symbol) -> Vec<(String, Option<bool>)> {
    let mut out = Vec::new();
    let mut add = |group: &str, extends: Option<bool>| {
        for item in group.split(',') {
            let name = hierarchy::last_segment(item);
            if re!(r"^[\p{L}_][\w$]*$").is_match(name) && name != symbol.name {
                // Kotlin resolves a qualified supertype such as Outer.Base
                // by its first segment, so keep the whole spelling.
                let spelling = re!(r"\s*\.\s*").replace_all(item.trim(), ".");
                if symbol.language == "Kotlin"
                    && re!(r"^[\p{L}_][\w$]*(?:\.[\p{L}_][\w$]*)+$").is_match(&spelling)
                {
                    out.push((spelling.into_owned(), extends));
                } else {
                    out.push((name.to_owned(), extends));
                }
            }
        }
    };
    let sig = &symbol.signature;
    match symbol.language.as_str() {
        "Kotlin" | "Swift"
            if matches!(
                symbol.kind.as_str(),
                "class" | "struct" | "enum" | "protocol" | "interface"
            ) =>
        {
            let kotlin = symbol.language == "Kotlin";
            let sig = header(sig, kotlin);
            let decl = sig
                .split(" where ")
                .next()
                .unwrap_or_default()
                .split('{')
                .next()
                .unwrap_or_default();
            if let Some((_, tail)) = decl.split_once(':') {
                for (pos, item) in tail.split(',').enumerate() {
                    let name = item.split(" by ").next().unwrap_or_default().trim();
                    // A Kotlin superclass constructor call or an interface's
                    // supertype extends; any other Kotlin supertype is a class
                    // (a secondary constructor calls super()) or an interface,
                    // so its resolved declaration decides. Swift only allows
                    // classes to inherit from another class.
                    if kotlin {
                        let base = name.strip_suffix("()");
                        add(
                            base.unwrap_or(name),
                            (base.is_some() || symbol.kind == "interface").then_some(true),
                        );
                    } else {
                        add(
                            name,
                            Some(symbol.kind == "protocol" || (pos == 0 && symbol.kind == "class")),
                        );
                    }
                }
            }
        }
        "Dart" => dart::bases(sig, add),
        "C++" if matches!(symbol.kind.as_str(), "class" | "struct") => {
            c_family::cpp(symbol, &mut out)
        }
        "Objective-C" => c_family::objc(sig, add),
        "Julia" => scientific::bases(sig, add),
        _ => {}
    }
    out
}
