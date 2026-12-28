//! Additional nominal bases in declaration headers. Drop balanced groups before
//! splitting a list: constructor arguments, generic constraints and type
//! arguments may themselves contain commas and colons.
use super::*;

pub(super) fn header(text: &str, preserve_calls: bool) -> String {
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
/// `own` keeps a base with the symbol's own last name (`Handler : a.Handler`),
/// which the hierarchy does not record, and an empty name for one that cannot
/// be read.
pub(super) fn bases(symbol: &Symbol, own: bool) -> Vec<(String, Option<bool>)> {
    let mut out = Vec::new();
    let mut add = |group: &str, extends: Option<bool>| {
        for item in group.split(',') {
            let name = hierarchy::last_segment(item);
            if re!(r"^[\p{L}_][\w$]*$").is_match(name) && (own || name != symbol.name) {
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
            } else if own && !item.trim().is_empty() && name != symbol.name {
                // A base that is no name, such as `A & B`.
                out.push((String::new(), None));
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
                .unwrap()
                .split('{')
                .next()
                .unwrap();
            if let Some((_, tail)) = decl.split_once(':') {
                for (pos, item) in tail.split(',').enumerate() {
                    let name = item.split(" by ").next().unwrap().trim();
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
        "Dart" => {
            let sig = header(sig, false);
            for c in re!(r"\b(extends|implements|with)\s+([\w.$]+(?:\s*,\s*[\w.$]+)*)")
                .captures_iter(&sig)
            {
                add(&c[2], Some(&c[1] == "extends"));
            }
            // `class Mid = Base with M;` declares a class that extends Base.
            if let Some(c) = re!(r"\bclass\s+[\w$]+\s*=\s*([\w.$]+)").captures(&sig) {
                add(&c[1], Some(true));
            }
        }
        "C++" if matches!(symbol.kind.as_str(), "class" | "struct") => {
            let sig = header(sig, false);
            if let Some(c) = re!(r"[^:]:([^:].*)$").captures(&sig) {
                for item in c[1].split(',') {
                    if let Some(name) = item.split_whitespace().last() {
                        add(name, Some(true));
                    }
                }
            }
        }
        "Objective-C" => {
            if let Some(c) =
                re!(r"^@(interface|protocol)\s+\w+\s*(?::\s*(\w+)\s*)?(?:<([\w,\s]+)>)?")
                    .captures(sig)
            {
                if let Some(base) = c.get(2) {
                    add(base.as_str(), Some(true));
                }
                if let Some(protocols) = c.get(3) {
                    add(protocols.as_str(), Some(&c[1] == "protocol"));
                }
            }
        }
        "Julia" => {
            let base = re!(
                r"^(?:mutable )?(?:abstract type|primitive type|struct)\s+\w+(?:\{[^}]*\})?\s*<:\s*([\w.]+)"
            );
            if let Some(c) = base.captures(sig) {
                add(&c[1], Some(true));
            }
        }
        _ => {}
    }
    out
}
