//! Structural Apex parser. Token offsets refer to the original source, even
//! when comments, string literals and SOQL contain declaration-like text.
use super::*;
use crate::next::pattern::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy)]
pub(crate) struct Token<'a> {
    pub text: &'a str,
    pub start: usize,
    pub line: usize,
    pub pair: usize,
}

impl Token<'_> {
    pub fn is(self, word: &str) -> bool {
        self.text.eq_ignore_ascii_case(word)
    }

    pub fn ident(self) -> bool {
        self.text
            .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
    }
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)\s+|//[^\n]*|/\*.*?\*/|'(?:\\.|[^'\\])*'|[a-zA-Z_][a-zA-Z0-9_]*|.")
});

// LaTeX class files and VB class modules share .cls. Only claim an Apex
// declaration after its annotations, comments and modifiers. Stop at the
// declaration keyword so a malformed body still reports a parser failure.
pub(crate) fn unrelated_class(path: &str, src: &[u8]) -> bool {
    if !path
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("cls"))
    {
        return false;
    }
    let source = String::from_utf8_lossy(src);
    let mut prefix = TOKEN
        .find_iter(source.trim_start_matches('\u{feff}'))
        .map(|m| m.as_str())
        .filter(|v| {
            !v.starts_with(char::is_whitespace) && !v.starts_with("//") && !v.starts_with("/*")
        })
        .peekable();
    while let Some(word) = prefix.next() {
        match word.to_ascii_lowercase().as_str() {
            "class" | "interface" | "enum" => return false,
            "public" | "private" | "protected" | "global" | "abstract" | "virtual" | "with"
            | "without" | "inherited" | "sharing" | "static" | "testmethod" => {}
            "@" => {
                prefix.next();
                if prefix.next_if_eq(&"(").is_some() {
                    for part in prefix.by_ref() {
                        if part == ")" {
                            break;
                        }
                    }
                }
            }
            _ => return true,
        }
    }
    true
}

pub(crate) fn tokens(src: &str) -> Result<Vec<Token<'_>>, &'static str> {
    let mut out = Vec::<Token>::new();
    let mut open = Vec::new();
    let mut line = 1;
    for m in TOKEN.find_iter(src) {
        let text = m.as_str();
        let mut token = Token {
            text,
            start: m.start(),
            line,
            pair: out.len(),
        };
        line += text.bytes().filter(|&b| b == b'\n').count();
        if text.starts_with(char::is_whitespace) || text.starts_with("//") || text.starts_with("/*")
        {
            continue;
        }
        if text == "'" || (text == "/" && src[m.start()..].starts_with("/*")) {
            return Err("unterminated literal or comment");
        }
        match text {
            "{" | "[" | "(" => open.push(out.len()),
            "}" | "]" | ")" => {
                let Some(i) = open.pop() else {
                    return Err("unexpected closing delimiter");
                };
                if !matches!((out[i].text, text), ("{", "}") | ("[", "]") | ("(", ")")) {
                    return Err("mismatched delimiters");
                }
                out[i].pair = out.len();
                token.pair = i;
            }
            _ => {}
        }
        out.push(token);
    }
    if !open.is_empty() {
        return Err("unterminated declaration or expression");
    }
    Ok(out)
}

pub(crate) fn type_start(tokens: &[Token<'_>], mut start: usize) -> usize {
    while start >= 2 && tokens[start - 1].is(".") && tokens[start - 2].ident() {
        start -= 2;
    }
    start
}

// A pair of comparison operators can straddle two arguments (a < b, c > d).
// In expressions, require a type context before discounting enclosed commas.
fn expression_type_arguments(t: &[Token<'_>], open: usize, close: usize) -> bool {
    if open == 0 || !t[open - 1].ident() {
        return false;
    }
    let start = type_start(t, open - 1);
    if start > 0 && (t[start - 1].is("new") || t[start - 1].is("instanceof")) {
        return true;
    }
    let mut after = close + 1;
    while t
        .get(after)
        .is_some_and(|v| v.is("[") && v.pair == after + 1)
    {
        after += 2;
    }
    t.get(after).is_some_and(|v| v.is(".")) && t.get(after + 1).is_some_and(|v| v.is("class"))
}

pub(crate) fn arity(t: &[Token<'_>], open: usize, declaration: bool) -> usize {
    let end = t[open].pair;
    if open + 1 == end {
        return 0;
    }
    let (_, commas) = comma_list(&t[..end], open + 1, !declaration);
    commas.len() + 1
}

pub(crate) fn declaration_end(t: &[Token<'_>], i: usize) -> (usize, Vec<usize>) {
    comma_list(t, i, false)
}

// Only top-level commas divide declarators or arguments. A collection
// literal in an expression belongs to it, not a property body.
fn comma_list(t: &[Token<'_>], mut i: usize, mut expression: bool) -> (usize, Vec<usize>) {
    let mut angles = Vec::new();
    let mut commas = Vec::new();
    while i < t.len() {
        match t[i].text {
            "}" | ")" | "]" | ";" => break,
            "{" if !expression => break,
            "=" => {
                angles.clear();
                expression = true;
            }
            "<" => angles.push((i, commas.len())),
            ">" => {
                if let Some((open, before)) = angles.pop() {
                    if !expression || expression_type_arguments(t, open, i) {
                        commas.truncate(before);
                    }
                }
            }
            "," => commas.push(i),
            _ => {}
        }
        i = i.max(t[i].pair) + 1;
    }
    (i, commas)
}

// Use the actual method parentheses and the header after annotations.
// Retain the original annotated signature for display and symbol identity.
pub(crate) fn parameter_types(t: &[Token<'_>], open: usize) -> Vec<String> {
    let mut start = open + 1;
    let (close, commas) = declaration_end(t, start);
    let mut params = Vec::new();
    for end in commas.into_iter().chain([close]) {
        if end > start + 1 {
            let ty = t[start..end - 1]
                .iter()
                .filter(|v| !v.is("final"))
                .map(|v| v.text)
                .collect::<String>();
            params.push(ty);
        }
        start = end + 1;
    }
    params
}

fn method_types(t: &[Token<'_>], head: usize, open: usize) -> (String, String) {
    let params = parameter_types(t, open);
    let result = t[head..open - 1]
        .iter()
        .skip_while(|v| {
            [
                "public",
                "private",
                "protected",
                "global",
                "static",
                "abstract",
                "virtual",
                "override",
                "webservice",
                "testmethod",
                "final",
            ]
            .iter()
            .any(|m| v.is(m))
        })
        .map(|v| v.text)
        .collect();
    (params.join(", "), result)
}

fn declarations(src: &str, out: &mut Vec<Entity>) -> Result<(), &'static str> {
    let t = tokens(src)?;
    let mut owners = Vec::<usize>::new();
    let mut i = 0;
    while i < t.len() {
        if t[i].is("}") {
            owners.pop();
            i += 1;
            continue;
        }
        let first = i;
        // Ignore annotations when classifying a declaration, but retain them
        // in its signature, hash and source range.
        while t.get(i).is_some_and(|v| v.is("@")) {
            if !t.get(i + 1).is_some_and(|v| v.ident()) {
                return Err("missing annotation name");
            }
            i += 2;
            if t.get(i).is_some_and(|v| v.is("(")) {
                i = i.max(t[i].pair) + 1;
            }
        }
        let head = i;
        let (boundary, mut commas) = declaration_end(&t, head);
        i = boundary;
        // Only these boundaries have a pair at or ahead of the cursor.
        // A closing delimiter would send the next iteration backwards.
        if i >= t.len() || !matches!(t[i].text, ";" | "{") {
            return Err("incomplete declaration");
        }
        let body = t[i].is("{");
        let end = t[i].pair;
        let header = &t[head..i];
        let owner = owners.last().map(|&p| out[p].name.as_str());
        let mut nested = false;
        let mut signature_types = None;
        let (kind, name) = if let Some(k) = header
            .iter()
            .position(|v| v.is("class") || v.is("interface") || v.is("enum") || v.is("trigger"))
            .filter(|&k| !header[..k].iter().any(|v| v.is("=") || v.is(".")))
        {
            if !body || !header.get(k + 1).is_some_and(|v| v.ident()) {
                return Err("missing type name or body");
            }
            let kind = header[k].text.to_ascii_lowercase();
            if kind == "trigger" {
                if !header.get(k + 2).is_some_and(|v| v.is("on"))
                    || !header.get(k + 3).is_some_and(|v| v.ident())
                    || !header.get(k + 4).is_some_and(|v| v.is("("))
                    || !header.last().is_some_and(|v| v.is(")"))
                {
                    return Err("invalid trigger declaration");
                }
            } else {
                nested = kind != "enum";
            }
            (kind, header[k + 1])
        } else if let Some(parent) = owner {
            let first_decl = &t[head..commas.first().copied().unwrap_or(i)];
            let decl = first_decl.split(|v| v.is("=")).next().unwrap_or_default();
            if let Some(last) = decl.last().filter(|v| v.is(")")) {
                let args = last.pair;
                if args <= head || !t[args - 1].ident() {
                    return Err("missing method name");
                }
                let name = t[args - 1];
                let constructor = name.is(parent.rsplit('.').next().unwrap_or_default());
                if !constructor {
                    signature_types = Some(Box::new(method_types(&t, head, args)));
                }
                (
                    if constructor { "constructor" } else { "method" }.to_owned(),
                    name,
                )
            } else if let Some(last) = decl.last().filter(|v| decl.len() >= 2 && v.ident()) {
                (
                    if body && decl.len() == header.len() {
                        "property"
                    } else {
                        "field"
                    }
                    .to_owned(),
                    *last,
                )
            } else {
                // Static and instance initializer blocks, or a trailing ';'.
                i = end + 1;
                continue;
            }
        } else {
            return Err("expected class, interface, enum or trigger");
        };
        if kind != "field" {
            commas.clear();
        }
        let prefix = &src[t[first].start..name.start];
        let mut part = first;
        for boundary in commas.into_iter().chain([i]) {
            let last = if boundary == i { end } else { boundary };
            let member = if part == first {
                name
            } else if part < boundary && t[part].ident() {
                t[part]
            } else {
                return Err("missing field name");
            };
            let start_byte = t[part].start;
            let end_byte = t[last].start + 1;
            let block = &src[start_byte..end_byte];
            // Later fields inherit the type and modifiers in their signature.
            // Their original source ranges stay separate for call ownership.
            let decl = &src[start_byte..t[boundary].start];
            let signature = if part == first {
                normalize(decl)
            } else {
                normalize(&format!("{prefix}{decl}"))
            };
            let owner = owners.last().map(|&p| out[p].name.as_str());
            let mut e = Entity {
                name: owner.map_or_else(
                    || member.text.to_owned(),
                    |p| format!("{p}.{}", member.text),
                ),
                signature,
                signature_types: signature_types.take(),
                bodyless: !body && kind == "method",
                kind: kind.clone(),
                start_line: t[part].line,
                end_line: t[last].line,
                name_line: member.line,
                declaration_line: t[if part == first { head } else { part }].line,
                source_start_byte: start_byte,
                source_end_byte: end_byte,
                body_hash: hash(&normalize(block)),
                ..Default::default()
            };
            e.fingerprint = fingerprint(&e, block);
            out.push(e);
            part = boundary + 1;
        }
        if nested {
            if owners.len() >= 2 {
                return Err("too many nested Apex types");
            }
            owners.push(out.len() - 1);
            i += 1;
        } else {
            i = end + 1;
        }
    }
    if out.is_empty() {
        return Err("no Apex declarations");
    }
    Ok(())
}

pub(super) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut result = Parsed::default();
    let source = String::from_utf8_lossy(src);
    if let Err(detail) = declarations(&source, &mut result.entities) {
        result
            .failures
            .push(diagnostic(path, "E_PARSE_ERROR", detail.into()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_retain_qualified_names_and_original_spans() {
        let source = b"// class Fake {}\npublic inherited sharing class C {\n class Inner { /* } */ String Label { get; set; } }\n @AuraEnabled(cacheable=true)\n public static List<Account> load() { return [SELECT Id FROM Account]; }\n public C() {}\n}";
        let result = parse("C.cls", source);
        assert!(result.failures.is_empty());
        let spans = result
            .entities
            .iter()
            .map(|e| (e.kind.as_str(), e.name.as_str(), e.start_line, e.end_line))
            .collect::<Vec<_>>();
        assert_eq!(
            spans,
            [
                ("class", "C", 2, 7),
                ("class", "C.Inner", 3, 3),
                ("property", "C.Inner.Label", 3, 3),
                ("method", "C.load", 4, 5),
                ("constructor", "C.C", 6, 6)
            ]
        );
        let method = &result.entities[3];
        assert_eq!(method.name_line, 5);
        assert_eq!(&source[method.source_start_byte..method.source_end_byte],b"@AuraEnabled(cacheable=true)\n public static List<Account> load() { return [SELECT Id FROM Account]; }");
    }

    #[test]
    fn field_groups_distinguish_generic_types_from_comparisons() {
        let source = b"class C {
            Type t = Map<String, Integer>.class, other = Map<Id, List<Account>>.class;
            Boolean before = a < b, after = c > d, last;
            Boolean matched = item instanceof Map<String, Object>, pending;
        }";
        let result = parse("C.cls", source);
        assert!(result.failures.is_empty());
        let fields: Vec<_> = result
            .entities
            .iter()
            .filter(|e| e.kind == "field")
            .map(|e| (e.name.as_str(), e.signature.as_str()))
            .collect();
        assert_eq!(
            fields,
            [
                ("C.t", "Type t = Map<String, Integer>.class"),
                ("C.other", "Type other = Map<Id, List<Account>>.class"),
                ("C.before", "Boolean before = a < b"),
                ("C.after", "Boolean after = c > d"),
                ("C.last", "Boolean last"),
                (
                    "C.matched",
                    "Boolean matched = item instanceof Map<String, Object>"
                ),
                ("C.pending", "Boolean pending"),
            ]
        );
    }

    #[test]
    fn broken_apex_has_a_file_diagnostic() {
        for source in [
            "public class X {",
            "trigger T on Account {}",
            "public interface { }",
            "class C { String s='oops; }",
            "/* unclosed",
            "class C { void f(] {} }",
            "class C { Worker a, ; }",
            "class C { @(x) }",
            "class C { @[] Integer x; }",
            "class C { @{} }",
            "class C { @Valid(value=true) @() void f() {} }",
            "class C { @ }",
            "garbage",
        ] {
            let result = parse("Broken.cls", source.as_bytes());
            assert_eq!(result.failures.len(), 1, "{source}");
            assert_eq!(result.failures[0].code, "E_PARSE_ERROR");
            assert_eq!(result.failures[0].file_path, "Broken.cls");
        }
    }
}
