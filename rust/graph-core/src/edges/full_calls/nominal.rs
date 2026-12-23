//! Additional nominal bases in declaration headers. Drop balanced groups before
//! splitting a list: constructor arguments, generic constraints and type
//! arguments may themselves contain commas and colons.
use super::*;

fn header(text: &str, preserve_calls: bool) -> String {
    let text = resolver::masked(text);
    let mut closers = Vec::new();
    let mut out = String::new();
    // Inside parentheses or brackets, < may be a comparison or Scala
    // type bound. The outer delimiter already protects nested commas.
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

pub(super) fn bases(symbol: &Symbol) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut add = |group: &str, extends| {
        for item in group.split(',') {
            let name = hierarchy::last_segment(item);
            if re!(r"^[\p{L}_][\w$]*$").is_match(name) && name != symbol.name {
                out.push((name.to_owned(), extends));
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
                    // External interfaces cannot be disambiguated by local lookup.
                    // Kotlin calls a superclass constructor, while Swift only
                    // allows classes to inherit from another class.
                    if kotlin {
                        let base = name.strip_suffix("()");
                        add(
                            base.unwrap_or(name),
                            base.is_some() || symbol.kind == "interface",
                        );
                    } else {
                        add(
                            name,
                            symbol.kind == "protocol" || (pos == 0 && symbol.kind == "class"),
                        );
                    }
                }
            }
        }
        "Scala" => {
            let sig = header(sig, false);
            if let Some((_, tail)) = sig.split_once(" extends ") {
                for (pos, item) in tail.split(" with ").enumerate() {
                    add(item, pos == 0 || symbol.kind == "trait");
                }
            }
        }
        "Dart" => {
            let sig = header(sig, false);
            for c in
                re!(r"\b(extends|implements|with)\s+([\w.]+(?:\s*,\s*[\w.]+)*)").captures_iter(&sig)
            {
                add(&c[2], &c[1] == "extends");
            }
        }
        "C++" if matches!(symbol.kind.as_str(), "class" | "struct") => {
            let sig = header(sig, false);
            if let Some(c) = re!(r"[^:]:([^:].*)$").captures(&sig) {
                for item in c[1].split(',') {
                    if let Some(name) = item.split_whitespace().last() {
                        add(name, true);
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
                    add(base.as_str(), true);
                }
                if let Some(protocols) = c.get(3) {
                    add(protocols.as_str(), &c[1] == "protocol");
                }
            }
        }
        "Julia" => {
            let base = re!(
                r"^(?:mutable )?(?:abstract type|primitive type|struct)\s+\w+(?:\{[^}]*\})?\s*<:\s*([\w.]+)"
            );
            if let Some(c) = base.captures(sig) {
                add(&c[1], true);
            }
        }
        _ => {}
    }
    out
}
