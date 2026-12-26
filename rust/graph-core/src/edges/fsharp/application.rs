//! F# juxtaposition calls. The scanner receives byte-preserving masked source.
//! Offside positions distinguish a new expression from a continued argument.
use super::*;
use std::collections::BTreeMap;

fn binding(word: &str) -> bool {
    matches!(
        word,
        "let"
            | "and"
            | "fun"
            | "function"
            | "member"
            | "val"
            | "use"
            | "override"
            | "abstract"
            | "new"
            | "extern"
            | "inherit"
    )
}

fn keyword(word: &str) -> bool {
    binding(word)
        || matches!(
            word,
            "as" | "assert"
                | "base"
                | "begin"
                | "class"
                | "default"
                | "delegate"
                | "do"
                | "done"
                | "downcast"
                | "downto"
                | "elif"
                | "else"
                | "end"
                | "exception"
                | "false"
                | "finally"
                | "fixed"
                | "for"
                | "global"
                | "if"
                | "in"
                | "inline"
                | "interface"
                | "internal"
                | "lazy"
                | "match"
                | "module"
                | "mutable"
                | "namespace"
                | "not"
                | "null"
                | "of"
                | "open"
                | "or"
                | "private"
                | "public"
                | "rec"
                | "return"
                | "select"
                | "static"
                | "struct"
                | "then"
                | "to"
                | "true"
                | "try"
                | "type"
                | "upcast"
                | "void"
                | "when"
                | "while"
                | "with"
                | "yield"
        )
}
fn ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '\'')
}
fn line(s: &str) -> &str {
    s.rsplit('\n').next().unwrap_or_default()
}
fn argument(before: &str, after: &str) -> bool {
    let next = after.trim_start_matches([' ', '\t']);
    let rest = next.trim_start_matches([' ', '\t', '\n', '\r']);
    if next.len() != rest.len()
        && line(&next[..next.len() - rest.len()]).len() <= indent(line(before))
    {
        return false;
    }
    if rest.starts_with("<|") {
        return true;
    }
    match rest.as_bytes().first() {
        Some(b'(' | b'[' | b'{' | b'"' | b'0'..=b'9') => true,
        Some(b'_' | b'a'..=b'z' | b'A'..=b'Z') => {
            !keyword(rest.split(|c| !ident(c)).next().unwrap_or_default())
        }
        _ => false,
    }
}

fn head(before: &str) -> bool {
    let end = before.trim_end_matches([' ', '\t']);
    let prev = end.trim_end_matches([' ', '\t', '\r', '\n']);
    if end.len() != prev.len() && line(before).len() <= indent(line(prev)) {
        return true;
    }
    match prev.chars().next_back() {
        Some(')' | ']' | '}' | ':' | '0'..='9') => false,
        Some(c) if ident(c) => keyword(prev.rsplit(|c| !ident(c)).next().unwrap_or_default()),
        _ => true,
    }
}

fn piped(before: &str) -> bool {
    let op = before
        .trim_end_matches([' ', '\t', '\r', '\n'])
        .rsplit(|c: char| !"!$%&*+-./<=>@^|~?".contains(c))
        .next()
        .unwrap_or_default();
    matches!(op, "|>" | "||>" | "|||>")
}

// A name bound without parameters shadows another callable throughout the
// block. A binding introducing a function still permits recursive calls.
fn finish_head<'a>(
    src: &'a str,
    bound: &mut HashSet<&'a str>,
    name: &mut Option<regex::Match<'a>>,
    end: usize,
) {
    if let Some(token) = name.take() {
        if src[token.end()..end].trim().is_empty() {
            bound.insert(token.as_str());
        }
    }
}
pub(super) fn scan<'a>(
    src: &'a str,
    callable: &HashSet<&str>,
    names: &mut BTreeMap<&'a str, bool>,
    mut tokens: Option<&mut scip::Tokens>,
) -> Option<HashSet<&'a str>> {
    if callable.is_empty() {
        return None;
    }
    let mut bound = HashSet::new();
    let mut pending = BTreeSet::new();
    let mut in_head = false;
    let mut lambda = false;
    let mut name = None;
    let mut last = 0;
    for m in re!(r"[A-Za-z_][A-Za-z0-9_']*").find_iter(src) {
        let start = last;
        let gap = &src[start..m.start()];
        last = m.end();
        if in_head {
            if let Some(i) = gap.find('=').into_iter().chain(gap.find("->")).min() {
                finish_head(src, &mut bound, &mut name, start + i);
                in_head = false;
            }
        }
        let word = m.as_str();
        if keyword(word) {
            if binding(word) {
                finish_head(src, &mut bound, &mut name, m.start());
                in_head = true;
                lambda = matches!(word, "fun" | "function");
            }
            continue;
        }
        let after = &src[m.end()..];
        if in_head {
            if !lambda && name.is_none() {
                if !after.trim_start_matches([' ', '\t']).starts_with('.') {
                    name = Some(m);
                }
            } else if lambda || !gap.contains(':') {
                bound.insert(word);
            }
            continue;
        }
        let before = &src[..m.start()];
        if callable.contains(word)
            && !before.ends_with(['.', '?', '`', '#', '\'', '%'])
            && (piped(before) || head(before) && argument(&src[..m.end()], after))
        {
            pending.insert(word);
            if let Some(tokens) = tokens.as_deref_mut() {
                tokens.push(word, m.start());
            }
        }
    }
    finish_head(src, &mut bound, &mut name, src.len());
    for candidate in pending {
        if !bound.contains(candidate) {
            names.insert(candidate, false);
        }
    }
    // The parenthesized and pipeline scanners may see this spelling too.
    // Keep the shadow set until the measured sites have been emitted.
    tokens.map(|_| bound)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_application_keeps_bindings_and_byte_offsets() {
        let src = "let f helper x =\r\n    helper x\r\n    add x\r\n    x |> add";
        let mut tokens = scip::Tokens::default();
        let mut names = BTreeMap::new();
        let bound = scan(
            src,
            &HashSet::from(["add", "helper"]),
            &mut names,
            Some(&mut tokens),
        )
        .unwrap();
        assert!(bound.contains("helper"));
        assert!(!bound.contains("add"));
        assert_eq!(names.into_keys().collect::<Vec<_>>(), ["add"]);
        assert_eq!(
            tokens.offsets("add"),
            &[src.find("add").unwrap(), src.rfind("add").unwrap()]
        );
    }

    #[test]
    fn application_is_bounded_by_bindings_and_head_position() {
        let known = HashSet::from(["add", "scale", "helper"]);
        for (src, want) in [
            ("let f x = add x 1", vec!["add"]),
            ("let f x = add { Total = 0 } x", vec!["add"]),
            ("let f x = add (scale 2 x)", vec!["add", "scale"]),
            ("let f xs = xs |> add", vec!["add"]),
            ("let f x = add <| x", vec!["add"]),
            ("let add x y = x + y", vec![]),
            ("let rec f x = g x\nand add y = y", vec![]),
            ("let f add = add", vec![]),
            ("let f = fun add -> add", vec![]),
            ("let f xs = List.map helper add", vec![]),
            ("let f = add", vec![]),
            ("let f = add = scale", vec![]),
            ("let f x = x.add y", vec![]),
            ("let f = { add = 1 }", vec![]),
            ("let f x = unknown x 1", vec![]),
            ("let f = \"add x 1\"", vec![]),
            ("let f = 1 // add x 1", vec![]),
            ("let f x =\n    add\n        x", vec!["add"]),
            ("let f x =\n    add\n    x", vec![]),
            ("let f x =\n    xs $|> add", vec![]),
            ("let f add = add 2", vec![]),
        ] {
            let text = crate::syntax::fsharp_direct(src);
            let mut names = BTreeMap::new();
            assert!(scan(&text, &known, &mut names, None).is_none());
            assert_eq!(names.into_keys().collect::<Vec<_>>(), want, "{src}");
        }
    }
}
