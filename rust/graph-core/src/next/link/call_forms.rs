//! Call spellings that the general parenthesized-expression scanner misses.
use super::*;
use std::collections::BTreeMap;

#[path = "../lang/scientific/r_calls.rs"]
mod r_calls;

/// Keep a name only when `keep` accepts the byte offset in `text` where it
/// is spelled.
pub(super) fn extend<'a>(
    lang: &str,
    text: &'a str,
    names: &mut BTreeMap<&'a str, bool>,
    mut tokens: Option<&mut scip::Tokens>,
    keep: &mut dyn FnMut(usize) -> bool,
) {
    if lang == "R" {
        r_calls::dotted(text, |name, at| {
            if keep(at) {
                names.insert(name, false);
                if let Some(tokens) = tokens.as_deref_mut() {
                    tokens.push(name, at);
                }
            }
        });
        return;
    }
    let reader = matches!(lang, "Clojure" | "ClojureScript") && crate::next::registered(lang);
    let pattern = match lang {
        _ if reader => re!(r"\(\s*([A-Za-z0-9_.$!?*+\-<>=/']+)"),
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
        // The Lisp reader already masked strings, comments and quoted data.
        // ns/*var* and ns// are qualified symbols, not C-style comments.
        _ if reader => text,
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
        let Some(c_match1) = c.get(1) else {
            continue;
        };
        let span = c_match1.range();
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
            // A lone slash is division, including as the name in ns//.
            // Java interop .member is not a call to the bare Clojure Var.
            name = if name == "/" || name.ends_with("//") {
                &name[name.len() - 1..]
            } else {
                name.rsplit('/').next().unwrap_or("")
            };
            if name.starts_with('.') {
                continue;
            }
            name = name.trim_end_matches('.');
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
        if !keep(span.start) {
            continue;
        }
        names.insert(name, false);
        if let Some(tokens) = tokens.as_deref_mut() {
            // Lua and Zig additions are member accesses. Their bare calls
            // already use the common scanner. Julia has a separate resolver.
            // syntax::call_sites already masks data in SQL and Clojure.
            match lang {
                "SQL" | "Kotlin" => tokens.push(name, span.start),
                "Clojure" | "ClojureScript" => {
                    // Measure only the name after an optional namespace.
                    // Omit .member and Class. interop from direct-call sites.
                    if name == "/" || text[span.clone()].rsplit('/').next() == Some(name) {
                        tokens.push(name, span.end - name.len());
                    }
                }
                _ => {}
            }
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

#[test]
fn clojure_prefix_calls_exclude_interop_and_keep_division() {
    for lang in ["Clojure", "ClojureScript"] {
        let mut names = BTreeMap::new();
        extend(
            lang,
            "(lazy-seq (step x)) (.assoc xs k v) (/ x 2)",
            &mut names,
            None,
            &mut |_| true,
        );
        assert!(names.contains_key("/") && names.contains_key("step"));
        assert!(!names.contains_key("seq") && !names.contains_key("assoc"));
    }
}

#[test]
fn clojure_qualified_symbols_do_not_mask_following_calls() {
    for lang in ["Clojure", "ClojureScript"] {
        let mut names = BTreeMap::new();
        extend(
            lang,
            "(do (core// x 2) (after-division)
 (get tags/*readers* k) (after-var) (+' x y))",
            &mut names,
            None,
            &mut |_| true,
        );
        for n in ["/", "after-division", "get", "after-var", "+'"] {
            assert!(names.contains_key(n), "{n} in {lang}");
        }
        assert!(!names.contains_key("+"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_head_offsets_keep_the_written_token() {
        for (lang, text, name) in [
            (
                "SQL",
                "SELECT '🐍 price(0)'; CREATE FUNCTION run() RETURNS int AS 'SELECT price(1) + price(2);' LANGUAGE SQL; -- price(3)",
                "price",
            ),
            (
                "Clojure",
                "(do \"🐍 go!\" (ns/go! 1) (go! 2) \"go!\")",
                "go!",
            ),
        ] {
            let mut names = BTreeMap::new();
            let mut tokens = scip::Tokens::default();
            let file = File { language: lang.into(), ..Default::default() };
            let filtered = crate::syntax::call_sites::filtered(&file, text);
            extend(
                lang,
                filtered.as_deref().unwrap_or(text),
                &mut names,
                Some(&mut tokens),
                &mut |_| true,
            );
            let offsets: Vec<_> = text.match_indices(name).map(|(i, _)| i).collect();
            assert_eq!(tokens.offsets(name), &offsets[1..3], "{lang}");
        }
    }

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
            extend(lang, body, &mut names, None, &mut |_| true);
            assert_eq!(names.into_keys().collect::<Vec<_>>(), [name], "{lang}");
        }
    }
}
