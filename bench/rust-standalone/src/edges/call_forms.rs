//! Call spellings that the general parenthesized-expression scanner misses.
use super::*;
use std::collections::BTreeMap;

pub(super) fn extend<'a>(lang: &str, text: &'a str, names: &mut BTreeMap<&'a str, bool>) {
    let pattern = match lang {
        "Clojure" | "ClojureScript" => re!(r"\(\s*([A-Za-z0-9_.$!?*+\-<>=/]+)"),
        "Kotlin" => re!(r"\b([A-Za-z_]\w*)[ \t]*\{"),
        "Lua" => re!(
            r"\b[A-Za-z_][A-Za-z0-9_]*(?:\s*[.:]\s*[A-Za-z_][A-Za-z0-9_]*)*\s*[.:]\s*([A-Za-z_][A-Za-z0-9_]*)\s*\("
        ),
        "Zig" => re!(r"\b[A-Za-z_][A-Za-z0-9_]*\s*\.\s*([A-Za-z_][A-Za-z0-9_]*)\s*\("),
        "SQL" => re!(
            r#"(?i)\b(?:@?[A-Za-z_][A-Za-z0-9_]*@?\s*\.\s*)*"?(@?[A-Za-z_][A-Za-z0-9_]*@?)"?\s*\("#
        ),
        "Julia" => re!(r"\b([A-Za-z_][A-Za-z0-9_]*!?)\s*(?:\{[^{}\n;()]*\})?\s*\("),
        _ => return,
    };
    let masked;
    let input = match lang {
        "SQL" => {
            masked = re!(r"(?ms)/\*.*?\*/|--[^\n]*")
                .replace_all(text, |c: &regex::Captures| " ".repeat(c[0].len()))
                .into_owned();
            masked.as_str()
        }
        _ => {
            masked = resolver::masked(text);
            masked.as_str()
        }
    };
    for c in pattern.captures_iter(input) {
        let span = c.get(1).unwrap().range();
        let Some(mut name) = text.get(span.clone()) else {
            continue;
        };
        if lang == "Kotlin" {
            let prev = input[..span.start].trim_end_matches([' ', '\t']);
            if prev.ends_with(['.', '?', ':', ',', '@', '>', '<'])
                || matches!(
                    prev.split_whitespace().next_back(),
                    Some(
                        "class"
                            | "interface"
                            | "object"
                            | "enum"
                            | "fun"
                            | "val"
                            | "var"
                            | "companion"
                            | "is"
                            | "as"
                    )
                )
                || matches!(
                    name,
                    "else"
                        | "try"
                        | "finally"
                        | "do"
                        | "when"
                        | "init"
                        | "companion"
                        | "object"
                        | "class"
                        | "interface"
                        | "enum"
                        | "fun"
                        | "val"
                        | "var"
                        | "get"
                        | "set"
                        | "where"
                        | "constructor"
                        | "suspend"
                        | "in"
                        | "is"
                        | "by"
                        | "catch"
                        | "run"
                        | "let"
                        | "also"
                        | "apply"
                        | "with"
                        | "use"
                        | "repeat"
                        | "lazy"
                        | "forEach"
                        | "map"
                        | "filter"
                        | "takeIf"
                        | "takeUnless"
                        | "synchronized"
                        | "withLock"
                        | "runCatching"
                )
            {
                continue;
            }
        }
        if lang == "Julia" && input[..span.start].trim_end().ends_with('.') {
            continue;
        }
        if lang.starts_with("Clojure") {
            name = name.rsplit('/').next().unwrap().trim_matches('.');
            if matches!(
                name,
                "" | "->"
                    | "->>"
                    | "as->"
                    | "case"
                    | "catch"
                    | "comment"
                    | "cond"
                    | "cond->"
                    | "cond->>"
                    | "def"
                    | "defmacro"
                    | "defmethod"
                    | "defmulti"
                    | "defn"
                    | "defn-"
                    | "defonce"
                    | "defprotocol"
                    | "defrecord"
                    | "deftype"
                    | "do"
                    | "doseq"
                    | "dotimes"
                    | "doto"
                    | "extend-protocol"
                    | "extend-type"
                    | "finally"
                    | "fn"
                    | "for"
                    | "if"
                    | "if-let"
                    | "if-not"
                    | "import"
                    | "let"
                    | "letfn"
                    | "loop"
                    | "new"
                    | "ns"
                    | "quote"
                    | "recur"
                    | "require"
                    | "set!"
                    | "throw"
                    | "try"
                    | "use"
                    | "var"
                    | "when"
                    | "when-let"
                    | "when-not"
                    | "while"
                    | "with-open"
            ) {
                continue;
            }
        }
        if lang == "SQL"
            && matches!(
                name.to_ascii_lowercase().as_str(),
                "array"
                    | "cast"
                    | "coalesce"
                    | "count"
                    | "date_part"
                    | "exists"
                    | "extract"
                    | "function"
                    | "greatest"
                    | "if"
                    | "least"
                    | "lower"
                    | "max"
                    | "min"
                    | "nullif"
                    | "procedure"
                    | "sum"
                    | "upper"
                    | "values"
            )
        {
            continue;
        }
        names.insert(name, false);
    }
}

// Only count unqualified applications of known file bindings. Exclude the
// declaration head, parameters, patterns, type names and qualified selectors.
pub(super) fn application<'a>(
    lang: &str,
    block: &'a str,
    file: &ByName<'_>,
    names: &mut BTreeMap<&'a str, bool>,
) {
    if lang != "F#" {
        return;
    }
    let Some((head, body)) = block.split_once('=') else {
        return;
    };
    let params: HashSet<_> = head
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\''))
        .collect();
    let masked = re!(r####"(?s)""".*?"""|"(?:\\.|[^"\\])*"|\(\*.*?\*\)|//[^\n]*"####).replace_all(
        body,
        |c: &regex::Captures| {
            let mut mask = " ".repeat(c[0].len());
            if c[0].starts_with('"') {
                mask.replace_range(..1, "0");
            }
            mask
        },
    );
    for m in re!(r"\b[a-z_][A-Za-z0-9_']*").find_iter(&masked) {
        let Some(name) = body.get(m.range()) else {
            continue;
        };
        if !file.contains_key(name) || params.contains(name) || masked[..m.start()].ends_with('.') {
            continue;
        }
        let rest = &masked[m.end()..];
        if rest.starts_with(char::is_whitespace)
            && rest
                .trim_start()
                .starts_with(|c: char| c.is_alphanumeric() || "_([{".contains(c))
        {
            names.insert(name, false);
        }
    }
}

pub(super) fn local_reason(lang: &str, to: &Symbol) -> &'static str {
    match lang {
        "Julia" if to.kind == "method" => {
            "direct Julia call expression resolved to same-container symbol"
        }
        _ => "direct call expression resolved to same-file symbol",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn list_heads_and_selectors() {
        for (lang, body, name) in [
            ("Clojure", "(defn run [] (lib/do-it 3))", "do-it"),
            ("Lua", "return a.b:insert(3)", "insert"),
            ("SQL", "SELECT schema.price(1); -- x.dropped()", "price"),
            ("Zig", "try io.write(bytes);", "write"),
            ("Julia", "update!(a)", "update!"),
        ] {
            let mut names = BTreeMap::new();
            extend(lang, body, &mut names);
            assert_eq!(names.into_keys().collect::<Vec<_>>(), [name], "{lang}");
        }
    }
}
