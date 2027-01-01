//! Credential-shaped values in signatures. A value is replaced by a marker
//! when the name it is bound to looks like a credential or the value itself
//! has a credential's shape: a URL or DSN with a password, or a token in a
//! provider's format. IDs, hashes and fingerprints keep the source as written.
use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// Shown in place of a value that looks like a credential.
pub(crate) const REDACTED: &str = "<redacted>";

#[derive(serde::Deserialize)]
struct NameRules {
    suffixes: Vec<String>,
    nouns: Vec<String>,
    metadata: Vec<String>,
    qualifiers: Vec<String>,
}

struct CredentialNames {
    mask: HashMap<String, bool>,
    suffixes: Vec<String>,
    qualifiers: HashSet<String>,
    longest: usize,
}

// The Go source redactor embeds the same vocabulary. Match compounds such
// as mot_de_passe, motDePasse and motdepasse across whole words only.
const NAME_RULES: &str = include_str!("../../../../internal/redact/credential-names.json");
static CREDENTIAL_NAMES: LazyLock<Option<CredentialNames>> = LazyLock::new(|| {
    let rules: NameRules = serde_json::from_str(NAME_RULES).ok()?;
    if rules.nouns.is_empty() || rules.suffixes.is_empty() {
        return None;
    }
    let mut mask = HashMap::new();
    let suffixes: Vec<_> = rules.suffixes.iter().map(|s| s.replace('_', "")).collect();
    mask.extend(suffixes.iter().cloned().map(|s| (s, true)));
    for (terms, sensitive) in [(rules.nouns, true), (rules.metadata, false)] {
        for term in terms {
            mask.insert(term.replace('_', ""), sensitive);
        }
    }
    let longest = mask.keys().map(String::len).max().unwrap_or_default();
    Some(CredentialNames {
        mask,
        suffixes,
        qualifiers: rules.qualifiers.into_iter().collect(),
        longest,
    })
});

pub(super) fn secret_name(name: &str) -> bool {
    let Some(rules) = &*CREDENTIAL_NAMES else {
        // A broken embedded vocabulary must never expose a credential.
        return true;
    };
    let has_suffix = |name: &str| {
        let folded: String = name
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        rules.suffixes.iter().any(|suffix| folded.ends_with(suffix))
    };
    // Keep the old ASCII folding as well as matching compatibility forms.
    if has_suffix(name) {
        return true;
    }
    let normalized;
    let name = if name.is_ascii() {
        name
    } else {
        normalized = name.nfkc().collect::<String>();
        if normalized != name && has_suffix(&normalized) {
            return true;
        }
        normalized.as_str()
    };
    let words = name_words(name);
    let mut key = String::new();
    for i in 0..words.len() {
        key.clear();
        let mut mask = false;
        for (j, word) in words.iter().enumerate().skip(i) {
            if key.len() + word.len() > rules.longest {
                break;
            }
            key.push_str(word);
            if let Some(&matched) = rules.mask.get(&key) {
                // The longest phrase wins here. A later noun still counts.
                mask = matched
                    && !words
                        .get(j + 1)
                        .is_some_and(|q| rules.qualifiers.contains(q));
            }
        }
        if mask {
            return true;
        }
    }
    false
}

fn name_words(name: &str) -> Vec<String> {
    use unicode_normalization::char::is_combining_mark;

    // Find camel-case and acronym boundaries before folding. An ASCII
    // transition keeps the original passwordé protection.
    let chars: Vec<_> = name.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let letter = c.is_alphabetic() || is_combining_mark(c);
        // Match unseparated kana, Han and Hangul compounds one character
        // at a time. The longest phrase still protects metadata such as 密码长度.
        if letter
            && matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}')
        {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            words.push(c.to_string());
            continue;
        }
        if !word.is_empty() {
            let prev = chars[i - 1];
            let upper = c.is_uppercase()
                && (prev.is_lowercase()
                    || prev.is_uppercase() && chars.get(i + 1).is_some_and(|c| c.is_lowercase()));
            if !letter || prev.is_ascii() != c.is_ascii() || upper {
                words.push(std::mem::take(&mut word));
            }
        }
        if letter {
            word.extend(c.to_lowercase());
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// Whether the text holds a credential by shape: a URL whose user
/// information carries a password, a scheme-less DSN (`user:pass@host`) at
/// the start of a quoted string, or a token in a known provider format.
pub(crate) fn secret_text(text: &[u8]) -> bool {
    url_password(text) || dsn(text) || provider_token(text)
}

// `scheme://user:password@host` anywhere in the text. The password may hold
// an unencoded `/`. A user name alone (`git@host`, `https://user@host`) is
// not a password, and neither is `host:8080/path@x`, a port then a path.
fn url_password(text: &[u8]) -> bool {
    let mut rest = text;
    while let Some(at) = rest.windows(3).position(|w| w == b"://") {
        rest = &rest[at + 3..];
        // Up to the first `@` or terminator. A terminator first means no
        // user information here; an `@` is judged and the scan resumes after
        // it, so a later URL in the same run (`a@x,y://u:p@h`) is still seen
        // and every byte is read a bounded number of times.
        let Some(stop) = rest.iter().position(|b| b"@\"'` \t\r\n<>".contains(b)) else {
            return false;
        };
        if rest[stop] != b'@' {
            rest = &rest[stop..];
            continue;
        }
        let mut info = &rest[..stop];
        // A nested scheme (`git::https://u:p@h`) starts the user information.
        if let Some(nested) = info.windows(3).rposition(|w| w == b"://") {
            info = &info[nested + 3..];
        }
        if userinfo_password(info) {
            return true;
        }
        rest = &rest[stop + 1..];
    }
    false
}

// `user:password` before an `@`. The user part holds no `/`, so the `@`
// cannot sit in a path; a password of digits up to a `/` is a port.
fn userinfo_password(info: &[u8]) -> bool {
    let Some(colon) = info.iter().position(|&b| b == b':') else {
        return false;
    };
    let (user, password) = (&info[..colon], &info[colon + 1..]);
    if password.is_empty() || user.iter().any(|b| b"/?#".contains(b)) {
        return false;
    }
    match password.iter().position(|&b| b == b'/') {
        Some(slash) => !password[..slash].iter().all(u8::is_ascii_digit),
        None => true,
    }
}

// `user:password@host` or `user:password@tcp(host)` at the start of a quoted
// string or of one of its lines, the form Go and MySQL drivers take without a
// scheme.
fn dsn(text: &[u8]) -> bool {
    text.iter().enumerate().any(|(i, &b)| {
        let body = if b"\"'`\n".contains(&b) {
            // After a quote, or at the start of a line of a multi-line
            // string or heredoc, past its indentation.
            let rest = &text[i + 1..];
            let indent = rest
                .iter()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            &rest[indent..]
        } else if i == 0 {
            text
        } else {
            return false;
        };
        dsn_at(body)
    })
}

fn dsn_at(body: &[u8]) -> bool {
    let user = body
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || b"._~+-".contains(b))
        .count();
    if user == 0 || body.get(user) != Some(&b':') || body[..user].eq_ignore_ascii_case(b"mailto") {
        return false;
    }
    let rest = &body[user + 1..];
    let password = rest
        .iter()
        .take_while(|b| !b.is_ascii_whitespace() && !b"@\"'`".contains(b))
        .count();
    // `scheme://user@host` has `//` where a password would start.
    password > 0
        && !b"/:".contains(&rest[0])
        && rest.get(password) == Some(&b'@')
        && rest
            .get(password + 1)
            .is_some_and(|b| b.is_ascii_alphanumeric() || b"([".contains(b))
        && !rest[..password].iter().all(u8::is_ascii_digit)
}

// A token in a provider's published format: a fixed prefix followed by a
// long run of token characters, or a PEM private key header.
fn provider_token(text: &[u8]) -> bool {
    const PREFIXES: [(&[u8], usize); 20] = [
        (b"ghp_", 30),
        (b"gho_", 30),
        (b"ghu_", 30),
        (b"ghs_", 30),
        (b"ghr_", 30),
        (b"github_pat_", 30),
        (b"glpat-", 20),
        (b"xoxb-", 20),
        (b"xoxp-", 20),
        (b"xoxa-", 20),
        (b"xoxr-", 20),
        (b"xoxs-", 20),
        (b"sk_live_", 20),
        (b"rk_live_", 20),
        (b"sk-ant-", 20),
        (b"sk-proj-", 20),
        (b"npm_", 30),
        (b"AKIA", 16),
        (b"ASIA", 16),
        (b"AIza", 30),
    ];
    let token = |b: &u8| b.is_ascii_alphanumeric() || b"_-".contains(b);
    for (i, _) in text.iter().enumerate() {
        if i > 0 && token(&text[i - 1]) {
            continue;
        }
        let rest = &text[i..];
        if rest.starts_with(b"-----BEGIN") {
            // The label follows within a header's length; looking no further
            // keeps a long run of BEGIN markers linear.
            let head = &rest[..rest.len().min(80)];
            let line = head
                .iter()
                .position(|&b| b == b'\n')
                .map_or(head, |e| &head[..e]);
            if line.windows(11).any(|w| w == b"PRIVATE KEY") {
                return true;
            }
        }
        for (prefix, min) in PREFIXES {
            if rest.starts_with(prefix)
                && rest[prefix.len()..].iter().take_while(|b| token(b)).count() >= min
            {
                return true;
            }
        }
    }
    false
}

/// Replaces credential-shaped default values in a Python, JavaScript or
/// TypeScript signature. The original signature is kept for the ID digest of
/// overloaded names, so redaction never re-keys a symbol.
pub(super) fn redact_defaults(node: Node, src: &[u8], e: &mut Entity) {
    if !e.signature.contains('=') {
        return;
    }
    let mut signature = e.signature.clone();
    let mut cursor = 0;
    let mut stack = vec![(node, 0, false)];
    while let Some((n, depth, credential_property)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        if let Some((name, value)) = default_parts(n, src) {
            // Under a credential-named default every non-empty string literal
            // in the value is replaced and the expression around it stays
            // readable (token=os.environ["TOKEN"]); the key a reader reads
            // is a name (secret=get_secret("db-name")); an empty literal
            // stays as written.
            // Each key or position in a pattern binds a separate value.
            // In {password, region}, region's default stays readable.
            let pattern = matches!(name.ty(), b"object_pattern" | b"array_pattern").then_some(name);
            let named = credential_property || (pattern.is_none() && credential_token(name, src));
            // A readable default can still hold credentials inside its value:
            // a string run under a credential-named key, keyword or pair
            // (cfg={"secret": "…"}, dict(secret="…"), [("secret", "…")]),
            // or a run whose joined text has a credential's shape
            // (conn=("mysql://u:…" "@h"), url = "…" + "…"). Those spans are
            // replaced in place; the rest of the default stays readable.
            let whole = normalize(&String::from_utf8_lossy(&src[n.start()..value.end()]));
            let mut spans = Vec::new();
            // A (user, password) pair under an auth keyword:
            // auth=("admin", "…"), basic_auth=["ops", "…"].
            if let Some((user, password)) = auth_pair(name.text(src), value) {
                value_spans(user, src, named, None, &mut spans);
                value_spans(password, src, true, None, &mut spans);
            } else {
                value_spans(value, src, named, pattern, &mut spans);
            }
            let shown = if spans.is_empty() {
                whole.clone()
            } else {
                let mut text = Vec::with_capacity(value.end() - n.start());
                let mut at = n.start();
                for span in &spans {
                    text.extend_from_slice(&src[at..span.start]);
                    text.extend_from_slice(REDACTED.as_bytes());
                    at = span.end;
                }
                text.extend_from_slice(&src[at..value.end()]);
                normalize(&String::from_utf8_lossy(&text))
            };
            // Defaults are met in source order, so the cursor moves past one
            // that stays readable: a later default's text inside its value
            // (note='password="x"', password="x") is not the later one. It
            // stops at the default's start instead when defaults are still
            // to come inside it: a destructuring pattern's own (in its left
            // side) or a lambda's or arrow function's in its value
            // (cb=lambda password="x": 0).
            if let Some(at) = signature[cursor..].find(&whole) {
                let at = cursor + at;
                if shown != whole {
                    signature.replace_range(at..at + whole.len(), &shown);
                }
                cursor = at;
                if matches!(
                    name.ty(),
                    b"identifier" | b"shorthand_property_identifier_pattern"
                ) && !holds_default(value, src)
                {
                    cursor += shown.len();
                }
            }
        }
        // Every default falls through: its pattern can hold defaults of its
        // own (`{ secret = "…" } = {}`), and so can a lambda or arrow function
        // anywhere in its value, inside a dictionary, list, object or call
        // (options={"cb": lambda password="…": 0}). Bodies and string
        // literals hold no parameter of this signature; skipping them keeps
        // the walk to the parameter lists and their values.
        if depth > 0
            && matches!(
                n.ty(),
                b"block"
                    | b"statement_block"
                    | b"class_body"
                    | b"decorated_definition"
                    | b"string"
                    | b"template_string"
            )
        {
            continue;
        }
        // In {password: local = ...}, the default belongs to both the
        // property and the local binding. Carry a key only down its value
        // pattern, never into a sibling or a function inside an initializer.
        let all_children =
            credential_property && matches!(n.ty(), b"object_pattern" | b"array_pattern");
        let binding = match n.ty() {
            b"pair_pattern"
                if credential_property
                    || n.field(b"key")
                        .is_some_and(|key| credential_token(key, src)) =>
            {
                n.field(b"value")
            }
            b"assignment_pattern" | b"object_assignment_pattern" if credential_property => {
                n.field(b"left")
            }
            _ => None,
        };
        for child in n.children().into_iter().rev() {
            let named = all_children || binding.is_some_and(|v| child.start() == v.start());
            stack.push((child, depth + 1, named));
        }
    }
    if signature != e.signature {
        e.id_signature = Some(std::mem::replace(&mut e.signature, signature).into());
    }
}

// If an initializer cannot be matched member by member (for example a
// call), check actual bindings, not the concatenated pattern text. In
// [token, type] the two names do not describe token_type.
fn credential_binding(pattern: Node, src: &[u8]) -> bool {
    let mut stack = vec![pattern];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"assignment_pattern" | b"object_assignment_pattern" => stack.extend(n.field(b"left")),
            b"pair_pattern" => {
                stack.extend(n.field(b"key"));
                stack.extend(n.field(b"value"));
            }
            b"array_pattern" | b"object_pattern" | b"rest_pattern" => stack.extend(n.children()),
            b"comment" => {}
            _ if credential_token(n, src) => return true,
            _ => {}
        }
    }
    false
}

// Compare the represented name, keeping the token and all offsets in the
// original spelling. Only identifiers and literal property names get here.
fn credential_token(node: Node, src: &[u8]) -> bool {
    let text = String::from_utf8_lossy(node.text(src));
    if text.contains('\\') {
        if let Some(name) = unescape_js_name(&text) {
            return secret_name(&name);
        }
    }
    secret_name(&text)
}

pub(crate) fn unescape_js_name(text: &str) -> Option<String> {
    decode_js_key(text, false)
}

// Only quoted and template keys accept identity escapes and continuations.
// Keep the conservative escape set for identifiers and binding checks.
pub(crate) fn unescape_js_literal(text: &str) -> Option<String> {
    decode_js_key(text, true)
}

fn decode_js_key(mut text: &str, literal: bool) -> Option<String> {
    if !text.contains('\\') {
        return Some(text.to_owned());
    }
    // A literal can spell one character with two UTF-16 escapes, even
    // across a line continuation. Decode the complete sequence so a lone
    // surrogate never matches an identifier through a replacement character.
    let mut units = Vec::with_capacity(text.len());
    while let Some((part, rest)) = text.split_once('\\') {
        units.extend(part.encode_utf16());
        let escape = rest.chars().next()?;
        text = &rest[escape.len_utf8()..];
        let value = match escape {
            'u' | 'x' => {
                let (hex, tail) = match escape {
                    'x' => text.split_at_checked(2)?,
                    _ if text.starts_with('{') => text[1..].split_once('}')?,
                    _ => text.split_at_checked(4)?,
                };
                text = tail;
                let point = u32::from_str_radix(hex, 16).ok()?;
                if literal && (0xd800..=0xdfff).contains(&point) {
                    units.push(point as u16);
                    continue;
                }
                char::from_u32(point)?
            }
            _ if !literal => return None,
            '\r' => {
                text = text.strip_prefix('\n').unwrap_or(text);
                continue;
            }
            '\n' | '\u{2028}' | '\u{2029}' => continue,
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{b}',
            '0' if !text.starts_with(|c: char| c.is_ascii_digit()) => '\0',
            '0'..='9' => return None,
            other => other,
        };
        units.extend_from_slice(value.encode_utf16(&mut [0; 2]));
    }
    units.extend(text.encode_utf16());
    String::from_utf16(&units).ok()
}

// Numeric property names undergo ToPropertyKey. A string such as "01"
// already is a property key and must never be coerced to a number.
fn numeric_js_key(text: &str) -> Option<String> {
    let digits = text.replace('_', "");
    let raw = digits.strip_suffix('n').unwrap_or(&digits);
    let integer = match raw.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some(u64::from_str_radix(&raw[2..], 16).ok()?),
        [b'0', b'o' | b'O', ..] => Some(u64::from_str_radix(&raw[2..], 8).ok()?),
        [b'0', b'b' | b'B', ..] => Some(u64::from_str_radix(&raw[2..], 2).ok()?),
        [b'0', _, ..] if raw.bytes().all(|b| matches!(b, b'0'..=b'7')) => {
            Some(u64::from_str_radix(raw, 8).ok()?)
        }
        _ => None,
    };
    if digits.ends_with('n') {
        return Some(integer.map_or_else(|| raw.to_owned(), |n| n.to_string()));
    }
    let number = match integer {
        Some(n) => n as f64,
        None => raw.parse::<f64>().ok()?,
    };
    Some(if number.is_infinite() {
        "Infinity".to_owned()
    } else if number >= 1e21 {
        format!("{number:e}").replace('e', "e+")
    } else if number != 0.0 && number < 1e-6 {
        format!("{number:e}")
    } else {
        number.to_string()
    })
}

// Named children omit array holes. Count only commas between children,
// including trailing holes in a spread literal. Never count comment text.
fn array_slots(array: Node, src: &[u8]) -> Vec<Option<Node>> {
    let mut slots = Vec::new();
    let (mut at, mut index) = (array.start(), 0);
    let commas = |text: &[u8]| text.iter().filter(|&&b| b == b',').count();
    for item in array.children() {
        index += commas(&src[at..item.start()]);
        at = item.end();
        if item.ty() != b"comment" {
            slots.resize(index + 1, None);
            slots[index] = Some(item);
        }
    }
    let len = index + commas(&src[at..array.end()]);
    slots.resize(slots.len().max(len), None);
    slots
}

// A shorthand or defaulted property claims its key even when the local
// is ordinary. Only the remaining properties belong to an object rest.
fn pattern_member(n: Node, src: &[u8]) -> Option<(Option<String>, Node)> {
    let (key, local) = match n.ty() {
        b"pair" | b"pair_pattern" => (n.field(b"key")?, n.field(b"value")?),
        // The anonymous get token distinguishes an accessor from a method
        // named get. Reading the property executes only the accessor.
        b"method_definition" if n.all_children().first()?.ty() == b"get" => {
            (n.field(b"name")?, n.field(b"body")?)
        }
        b"object_assignment_pattern" => (n.field(b"left")?, n),
        b"shorthand_property_identifier_pattern" => (n, n),
        _ => return None,
    };
    // A computed expression can select any property. Only a literal
    // determines a key here. Keep an empty literal distinct from unknown.
    let key = if key.ty() == b"computed_property_name" {
        key.children()
            .into_iter()
            .find(|n| n.ty() != b"comment")
            .filter(|n| matches!(n.ty(), b"string" | b"template_string" | b"number"))
    } else {
        Some(key)
    };
    let name = key.and_then(|k| {
        let text = k.text(src);
        if k.child(b"template_substitution").is_some() {
            return None;
        }
        if k.ty() == b"number" {
            return numeric_js_key(std::str::from_utf8(text).ok()?);
        }
        let name = if matches!(k.ty(), b"string" | b"template_string") {
            literal_content(text)
        } else {
            String::from_utf8_lossy(text).into_owned()
        };
        if name.contains('\\') {
            unescape_js_name(&name)
        } else {
            Some(name)
        }
    });
    Some((name, local))
}

// A getter can return through several branches. Only its own return
// expressions supply values, not its conditions or nested functions.
fn each_member_value(member: Node, mut visit: impl FnMut(Node)) {
    if member.ty() != b"statement_block" {
        visit(member);
        return;
    }
    let mut stack = vec![member];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"return_statement" => {
                if let Some(value) = n.children().into_iter().find(|c| c.ty() != b"comment") {
                    visit(value);
                }
            }
            b"function_declaration"
            | b"function_expression"
            | b"arrow_function"
            | b"generator_function"
            | b"generator_function_declaration"
            | b"method_definition" => {}
            _ => stack.extend(n.children()),
        }
    }
}

// In a destructured default a local name can also make its initializer
// sensitive: {source: password} = {source: …}, or [token, mode] = […, …].
// Match parsed members by key or position, never by order in an object.
// Ordinary credential keys on the right still go through value_spans.
// A fallback expression and its left operand share the same start. Track
// the whole span so a sensitive operand cannot mask its sibling branch.
fn pattern_values(pattern: Node, value: Node, src: &[u8]) -> HashSet<(usize, usize)> {
    let mut sensitive = HashSet::new();
    let mut pending = vec![(pattern, value, 0)];
    while let Some((binding, init, depth)) = pending.pop() {
        if depth >= LIMIT {
            continue;
        }
        match (binding.ty(), init.ty()) {
            (b"assignment_pattern" | b"object_assignment_pattern", _) => {
                if let Some(left) = binding.field(b"left") {
                    pending.push((left, init, depth + 1));
                }
            }
            (b"identifier" | b"shorthand_property_identifier_pattern", _)
                if credential_token(binding, src) =>
            {
                sensitive.insert((init.start(), init.end()));
            }
            // Wrappers and fallback branches preserve which member is
            // bound. Skip type annotations and a ternary's condition.
            (
                _,
                b"parenthesized_expression"
                | b"as_expression"
                | b"satisfies_expression"
                | b"non_null_expression"
                | b"type_assertion",
            ) => {
                let mut children = init.children().into_iter().filter(|n| n.ty() != b"comment");
                let inner = if init.ty() == b"type_assertion" {
                    children.next_back()
                } else {
                    children.next()
                };
                if let Some(inner) = inner {
                    pending.push((binding, inner, depth + 1));
                }
            }
            (_, b"ternary_expression") => {
                for branch in [init.field(b"consequence"), init.field(b"alternative")]
                    .into_iter()
                    .flatten()
                {
                    pending.push((binding, branch, depth + 1));
                }
            }
            (_, b"binary_expression")
                if init
                    .field(b"operator")
                    .is_some_and(|op| matches!(op.text(src), b"||" | b"??" | b"&&")) =>
            {
                for branch in [init.field(b"left"), init.field(b"right")]
                    .into_iter()
                    .flatten()
                {
                    pending.push((binding, branch, depth + 1));
                }
            }
            (b"object_pattern", b"object") => {
                // Several aliases can read the same property. Keep all
                // sensitive paths, and retain ordinary keys to exclude them
                // from a sensitive rest binding.
                let mut claimed = HashSet::new();
                let mut whole = HashSet::new();
                let mut nested = HashMap::<_, Vec<Node>>::new();
                let mut rest = false;
                for entry in binding.children() {
                    if entry.ty() == b"rest_pattern" {
                        rest = credential_binding(entry, src);
                    } else if let Some((key, local)) = pattern_member(entry, src) {
                        claimed.insert(key.clone());
                        if key.as_deref().is_some_and(secret_name) {
                            whole.insert(key);
                        } else if credential_binding(local, src) {
                            if local.ty() == b"identifier" {
                                whole.insert(key);
                            } else {
                                nested.entry(key).or_default().push(local);
                            }
                        }
                    }
                }
                for item in init.children() {
                    if item.ty() == b"spread_element" {
                        if let Some(inner) =
                            item.children().into_iter().find(|n| n.ty() != b"comment")
                        {
                            pending.push((binding, inner, depth + 1));
                        }
                    } else if let Some((key, member)) = pattern_member(item, src) {
                        // An unknown key on either side may select any
                        // property. Match nested paths separately to avoid
                        // masking the other fields of a selected object.
                        let mask = (rest && (key.is_none() || !claimed.contains(&key)))
                            || whole.contains(&None)
                            || whole.contains(&key)
                            || (key.is_none() && !whole.is_empty());
                        if !mask && nested.is_empty() {
                            continue;
                        }
                        each_member_value(member, |value| {
                            if mask {
                                sensitive.insert((value.start(), value.end()));
                                return;
                            }
                            let bind = |&alias: &Node| pending.push((alias, value, depth + 1));
                            if key.is_none() {
                                nested.values().flatten().for_each(bind);
                            } else {
                                nested
                                    .get(&key)
                                    .into_iter()
                                    .chain(nested.get(&None))
                                    .flatten()
                                    .for_each(bind);
                            }
                        });
                    }
                }
            }
            (b"array_pattern", b"array") => {
                let locals = array_slots(binding, src);
                let rest = locals
                    .last()
                    .copied()
                    .flatten()
                    .filter(|n| n.ty() == b"rest_pattern");
                let last_secret = locals
                    .iter()
                    .rposition(|slot| slot.is_some_and(|n| credential_binding(n, src)));
                let secret_rest = rest.is_some_and(|n| credential_binding(n, src));
                let mut items = array_slots(init, src);
                items.reverse();
                let (mut index, mut uncertain) = (0, false);
                while let Some(slot) = items.pop() {
                    let Some(item) = slot else {
                        index += 1;
                        continue;
                    };
                    // Inline spreads have known positions. An unknown spread
                    // can be empty, so index is a lower bound thereafter.
                    let spread = item.ty() == b"spread_element";
                    if spread {
                        if let Some(inner) = item.child(b"array") {
                            items.extend(array_slots(inner, src).into_iter().rev());
                            continue;
                        }
                        uncertain = true;
                    }
                    if uncertain {
                        if secret_rest || last_secret.is_some_and(|last| index <= last) {
                            sensitive.insert((item.start(), item.end()));
                        }
                    } else if let Some(local) = locals.get(index).copied().unwrap_or(rest) {
                        // An elision consumes a slot. Only positions past
                        // the pattern fall through to the rest binding.
                        pending.push((local, item, depth + 1));
                    }
                    if !spread {
                        index += 1;
                    }
                }
            }
            (_, b"identifier" | b"null" | b"undefined" | b"number") => {}
            (b"object_pattern" | b"array_pattern" | b"rest_pattern", _)
                if credential_binding(binding, src) =>
            {
                sensitive.insert((init.start(), init.end()));
            }
            _ => {}
        }
    }
    sensitive
}

// The spans, in source order, of the string runs inside a default's value
// that the shared rule replaces: a run that is the value of a key, keyword or
// two-element pair whose name is credential-shaped (`named`), or whose joined
// text has a credential's shape (secret_text) or holds a credential line
// (secret_lines). Nested parameter defaults are left to the caller's walk.
fn value_spans(
    node: Node,
    src: &[u8],
    named: bool,
    pattern: Option<Node>,
    spans: &mut Vec<std::ops::Range<usize>>,
) {
    let mut bound = pattern
        .map(|p| pattern_values(p, node, src))
        .unwrap_or_default();
    let mut stack = vec![(node, named, 0)];
    while let Some((n, named, depth)) = stack.pop() {
        let named = named || bound.contains(&(n.start(), n.end()));
        if depth >= LIMIT || (depth > 0 && default_parts(n, src).is_some()) {
            continue;
        }
        if let Some(joined) = string_run(n, src) {
            if judged(named, &joined) {
                spans.push(n.start()..n.end());
            }
            continue;
        }
        // A `+` chain that is not all literals: flatten it once, judge each
        // maximal run of literal operands on its joined text ("u:" + "pw@h"
        // + name), and walk the other operands on their own. Each chain node
        // is visited once, so this stays linear.
        if is_plus(n, src) {
            let mut run: Vec<(usize, usize, String)> = Vec::new();
            let flush = |run: &mut Vec<(usize, usize, String)>,
                         spans: &mut Vec<std::ops::Range<usize>>| {
                if !run.is_empty() {
                    let joined: String = run.iter().map(|(_, _, t)| t.as_str()).collect();
                    if run.len() > MAX_RUN_PIECES || judged(named, &joined) {
                        spans.push(run[0].0..run[run.len() - 1].1);
                    }
                    run.clear();
                }
            };
            for operand in plus_operands(n, src) {
                match literal_operand(operand, src) {
                    Some(text) => run.push((operand.start(), operand.end(), text)),
                    None => {
                        flush(&mut run, spans);
                        stack.push((operand, named, depth + 1));
                    }
                }
            }
            flush(&mut run, spans);
            continue;
        }
        // A read names its fallback: os.environ.get("DB_PASSWORD", "…"),
        // getenv(…), config.get(…), process.env.DB_PASSWORD || "…", ?? and
        // Python `or`. The key read is a name, never masked by name.
        if let Some((key, rest, name_key)) = read_call(n, src) {
            let name = string_run(key, src).unwrap_or_default();
            // A key that is a name by the reader's API stays readable; any
            // other key is a value under a credential name.
            stack.push((key, named && !name_key, depth + 1));
            for arg in rest {
                stack.push((arg, named || secret_name(&name), depth + 1));
            }
            continue;
        }
        // The password argument of a basic-auth constructor:
        // HTTPBasicAuth("admin", "…"), BasicAuth(login, "…").
        if let Some(args) = auth_call(n, src) {
            for (k, arg) in args.into_iter().enumerate() {
                stack.push((arg, named || k == 1, depth + 1));
            }
            continue;
        }
        // A chain of ||, ?? or or that holds a credential-named read names
        // every operand, on either side of the read and past other operands:
        // os.getenv("DB_PASSWORD") or x or "…", "…" or x or
        // os.getenv("DB_PASSWORD"). Otherwise its operands stay under the
        // enclosing name (password=os.getenv("DB_PASS", "…") or None). A
        // reader's key stays a name (read_call). The chain is flattened once,
        // here at its outermost link, and its operands are pushed directly,
        // so no nested link is flattened again.
        if let Some((operands, overflow)) = or_chain(n, src) {
            let credential = overflow
                || operands
                    .iter()
                    .any(|&o| read_name(o, src).is_some_and(|name| secret_name(&name)));
            stack.extend(
                operands
                    .into_iter()
                    .rev()
                    .map(|o| (o, named || credential, depth + 1)),
            );
            continue;
        }
        if let Some((object, index)) = subscript(n) {
            stack.push((index, false, depth + 1));
            stack.push((object, named, depth + 1));
            continue;
        }
        // The getter's own name binds its result even when no object
        // pattern reads it. Conditions and nested functions stay separate.
        if n.ty() == b"method_definition" {
            if let Some((Some(key), body)) = pattern_member(n, src) {
                if secret_name(&key) {
                    each_member_value(body, |value| {
                        bound.insert((value.start(), value.end()));
                    });
                }
            }
        }
        let children = n.children();
        let pair = match n.ty() {
            b"pair" => n.field(b"key").zip(n.field(b"value")),
            b"keyword_argument" => n.field(b"name").zip(n.field(b"value")),
            // A two-element tuple, list or array whose first element is a
            // string naming the second: [("secret", "…")], [["token", "…"]].
            b"tuple" | b"list" | b"array" => {
                let elements: Vec<_> = children
                    .iter()
                    .copied()
                    .filter(|c| !matches!(c.ty(), b"(" | b")" | b"[" | b"]" | b","))
                    .collect();
                // Under a credential name, or when the first element has a
                // credential's shape, it is a value, not a name: no pair.
                match elements[..] {
                    [key, value]
                        if !named && string_run(key, src).is_some_and(|k| !judged(false, &k)) =>
                    {
                        Some((key, value))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((key, value)) = pair {
            let name = string_run(key, src)
                .unwrap_or_else(|| String::from_utf8_lossy(key.text(src)).into_owned());
            if let Some((user, password)) = auth_pair(name.as_bytes(), value) {
                stack.push((password, true, depth + 1));
                stack.push((user, named, depth + 1));
                stack.push((key, false, depth + 1));
                continue;
            }
            // Under a credential name every string run is replaced, at any
            // depth; the key itself is a name, not a value.
            let sensitive = if n.ty() == b"pair" && key.text(src).contains(&b'\\') {
                credential_token(key, src)
            } else {
                secret_name(&name)
            };
            stack.push((value, named || sensitive, depth + 1));
            // The key is a name: judged by its shape only.
            stack.push((key, false, depth + 1));
            continue;
        }
        stack.extend(children.into_iter().rev().map(|c| (c, named, depth + 1)));
    }
    spans.sort_by_key(|r| r.start);
}

// The (user, password) elements of a two-element tuple, list or array bound
// to an auth keyword (auth, basic_auth, http_auth, basicAuth, httpAuth); the
// Go quoted-source rule uses the same names (redact.authName).
fn auth_pair(name: &[u8], value: Node) -> Option<(Node, Node)> {
    let name: Vec<u8> = trim(name)
        .iter()
        .filter(|&&b| !matches!(b, b'_' | b'$' | b'"' | b'\''))
        .map(u8::to_ascii_lowercase)
        .collect();
    if !matches!(&name[..], b"auth" | b"basicauth" | b"httpauth") {
        return None;
    }
    if !matches!(value.ty(), b"tuple" | b"list" | b"array") {
        return None;
    }
    let elements: Vec<_> = value
        .children()
        .into_iter()
        .filter(|c| !matches!(c.ty(), b"(" | b")" | b"[" | b"]" | b"," | b"comment"))
        .collect();
    match elements[..] {
        [user, password] => Some((user, password)),
        _ => None,
    }
}

// The arguments of a call to a basic-auth constructor or setter, whose
// second positional argument is a password: HTTPBasicAuth, HTTPDigestAuth,
// aiohttp.BasicAuth, SetBasicAuth (redact.authCallee).
fn auth_call(n: Node, src: &[u8]) -> Option<Vec<Node>> {
    let function = match n.ty() {
        b"call" | b"call_expression" => n.field(b"function")?,
        b"new_expression" => n.field(b"constructor")?,
        _ => return None,
    };
    let callee = match function.ty() {
        b"attribute" => function.field(b"attribute")?,
        b"member_expression" => function.field(b"property")?,
        _ => function,
    };
    let callee = trim(callee.text(src));
    if ![&b"BasicAuth"[..], b"DigestAuth", b"ProxyAuth"]
        .iter()
        .any(|suffix| callee.ends_with(suffix))
    {
        return None;
    }
    Some(
        n.field(b"arguments")?
            .children()
            .into_iter()
            .filter(|c| !matches!(c.ty(), b"(" | b")" | b"," | b"comment"))
            .collect(),
    )
}

// The reader list, shared with the Go quoted-source rule (redact.readerKind):
// Some(name_key) for a call that reads a key, whose first string argument is
// the key and whose later arguments are its fallback. name_key says the key
// is, by the reader's API, a name and stays readable under a
// credential-named binding. Case and underscores are ignored: getenv,
// Getenv, get_env, get_secret, GetSecret, read_secret and env read a name
// wherever they are called; get, getOrDefault, getProperty and the typed
// getters (get_str, getString, get_int, getBool, …; TYPED_GETTERS) only as a
// method (os.environ.get, config.get, cfg.get_str); fetch as ENV.fetch. Any other method fetch (settings.fetch("DB_PASSWORD", "…"))
// reads a key that names its fallback, but the key is no name by its API.
fn reader_kind(name: &[u8], receiver: Option<&[u8]>) -> Option<bool> {
    let name: Vec<u8> = name
        .iter()
        .filter(|&&b| b != b'_')
        .map(u8::to_ascii_lowercase)
        .collect();
    match &name[..] {
        b"getenv" | b"getsecret" | b"readsecret" | b"env" => Some(true),
        b"get" | b"getordefault" | b"getproperty" => receiver.map(|_| true),
        b"fetch" => receiver.map(|r| r == b"ENV"),
        _ => match name.strip_prefix(b"get") {
            Some(typed) if TYPED_GETTERS.contains(&typed) => receiver.map(|_| true),
            _ => None,
        },
    }
}

// The types a typed getter names after get (get_str, getString, get_int,
// getBool); the Go quoted-source rule uses the same list (redact.typedGetters).
const TYPED_GETTERS: [&[u8]; 23] = [
    b"str",
    b"string",
    b"int",
    b"integer",
    b"long",
    b"float",
    b"double",
    b"bool",
    b"boolean",
    b"number",
    b"bytes",
    b"list",
    b"array",
    b"dict",
    b"map",
    b"path",
    b"duration",
    b"uint",
    b"int64",
    b"int32",
    b"float64",
    b"char",
    b"short",
];

// A call that reads a key: its key argument and the fallback arguments
// (positional, or a `default=` keyword).
fn read_call(n: Node, src: &[u8]) -> Option<(Node, Vec<Node>, bool)> {
    if !matches!(n.ty(), b"call" | b"call_expression") {
        return None;
    }
    let function = n.field(b"function")?;
    let (callee, receiver) = match function.ty() {
        b"attribute" => (function.field(b"attribute")?, function.field(b"object")),
        b"member_expression" => (function.field(b"property")?, function.field(b"object")),
        _ => (function, None),
    };
    // The receiver's own name: ENV in ENV.fetch, environ in os.environ.get.
    let receiver = receiver.map(|r| {
        let text = trim(r.text(src));
        let start = text
            .iter()
            .rposition(|&b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'$'))
            .map_or(0, |at| at + 1);
        &text[start..]
    });
    let name_key = reader_kind(trim(callee.text(src)), receiver)?;
    let args: Vec<_> = n
        .field(b"arguments")?
        .children()
        .into_iter()
        .filter(|c| !matches!(c.ty(), b"(" | b")" | b"," | b"comment"))
        .collect();
    let (key, rest) = args.split_first()?;
    string_run(*key, src)?;
    let rest = rest
        .iter()
        .map(|&a| match a.ty() {
            b"keyword_argument" => a.field(b"value").unwrap_or(a),
            _ => a,
        })
        .collect();
    Some((*key, rest, name_key))
}

// The operands of a chain of ||, ?? and Python or at n, in source order,
// read through nested links of the chain; None when n is no such link. Past
// MAX_RUN_NODES links the rest is returned unread and overflow is set: the
// caller masks the chain rather than judging it (fail closed), and each
// unread part is a separate chain, so every link is read once.
fn or_chain(n: Node, src: &[u8]) -> Option<(Vec<Node>, bool)> {
    const MAX_RUN_NODES: usize = 4 * MAX_RUN_PIECES;
    let link = |n: Node| {
        matches!(n.ty(), b"binary_expression" | b"boolean_operator")
            && n.field(b"operator")
                .is_some_and(|o| matches!(trim(o.text(src)), b"||" | b"??" | b"or"))
    };
    if !link(n) {
        return None;
    }
    let (mut operands, mut stack, mut visited) = (Vec::new(), vec![n], 0);
    while let Some(at) = stack.pop() {
        visited += 1;
        if visited > MAX_RUN_NODES {
            operands.push(at);
            operands.extend(stack.drain(..).rev());
            return Some((operands, true));
        }
        match (link(at), at.field(b"left"), at.field(b"right")) {
            (true, Some(left), Some(right)) => {
                stack.push(right);
                stack.push(left);
            }
            _ => operands.push(at),
        }
    }
    Some((operands, false))
}

// The name a read uses: process.env.NAME, env.NAME, env["NAME"],
// config.get("NAME").
fn read_name(n: Node, src: &[u8]) -> Option<String> {
    match n.ty() {
        // A bare name read: password || "…".
        b"identifier" => Some(String::from_utf8_lossy(trim(n.text(src))).into_owned()),
        b"member_expression" => {
            Some(String::from_utf8_lossy(trim(n.field(b"property")?.text(src))).into_owned())
        }
        b"attribute" => {
            Some(String::from_utf8_lossy(trim(n.field(b"attribute")?.text(src))).into_owned())
        }
        b"subscript" | b"subscript_expression" => string_run(subscript(n)?.1, src),
        b"call" | b"call_expression" => string_run(read_call(n, src)?.0, src),
        b"parenthesized_expression" => {
            let inner: Vec<_> = n
                .children()
                .into_iter()
                .filter(|c| !matches!(c.ty(), b"(" | b")"))
                .collect();
            match inner[..] {
                [only] => read_name(only, src),
                _ => None,
            }
        }
        _ => None,
    }
}

// The object and the string index of a subscript read: env["NAME"].
fn subscript(n: Node) -> Option<(Node, Node)> {
    let (object, index) = match n.ty() {
        b"subscript" => (n.field(b"value")?, n.field(b"subscript")?),
        b"subscript_expression" => (n.field(b"object")?, n.field(b"index")?),
        _ => return None,
    };
    matches!(index.ty(), b"string" | b"template_string").then_some((object, index))
}

/// Applies the shared rule to the decorators a signature carries
/// (@Injectable({ secret: "…" }) class …, a method's or a Python
/// definition's decorators): string runs under credential-named keys, or
/// credential-shaped, are replaced in place.
pub(super) fn redact_decorators(node: Node, src: &[u8], e: &mut Entity) {
    if !e.signature.contains('@') {
        return;
    }
    let mut decorators = Vec::new();
    let mut stack = vec![(node, 0)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        if n.ty() == b"decorator" {
            decorators.push(n);
            continue;
        }
        if depth > 0
            && matches!(
                n.ty(),
                b"class_body"
                    | b"statement_block"
                    | b"block"
                    | b"formal_parameters"
                    | b"parameters"
            )
        {
            continue;
        }
        stack.extend(n.children().into_iter().map(|c| (c, depth + 1)));
    }
    // A method's decorators precede it in the class body; a Python
    // definition's sit on its decorated_definition parent.
    let mut previous = node.sibling(false);
    while let Some(p) = previous.filter(|p| p.ty() == b"decorator") {
        decorators.push(p);
        previous = p.sibling(false);
    }
    if let Some(parent) = node.parent().filter(|p| p.ty() == b"decorated_definition") {
        decorators.extend(
            parent
                .children()
                .into_iter()
                .filter(|c| c.ty() == b"decorator"),
        );
    }
    let mut signature = e.signature.clone();
    for decorator in decorators {
        let mut spans = Vec::new();
        value_spans(decorator, src, false, None, &mut spans);
        if spans.is_empty() {
            continue;
        }
        let whole = normalize(&String::from_utf8_lossy(decorator.text(src)));
        let mut text = Vec::new();
        let mut at = decorator.start();
        for span in &spans {
            text.extend_from_slice(&src[at..span.start]);
            text.extend_from_slice(REDACTED.as_bytes());
            at = span.end;
        }
        text.extend_from_slice(&src[at..decorator.end()]);
        let shown = normalize(&String::from_utf8_lossy(&text));
        signature = signature.replacen(&whole, &shown, 1);
    }
    if signature != e.signature {
        let original = std::mem::replace(&mut e.signature, signature);
        e.id_signature.get_or_insert_with(|| original.into());
    }
}

/// How many literals one run joins; the Go quoted-source rule uses the same
/// bound (redact.maxRunPieces). A longer run is masked whole: the bound
/// fails closed.
pub(crate) const MAX_RUN_PIECES: usize = 4096;

// The joined text string_run reports for a run it could not finish: past
// MAX_RUN_PIECES literals, or past MAX_RUN_NODES nodes of structure. judged
// masks it whatever its name.
const RUN_OVERFLOW: &str = "\u{0}run-overflow";

// The joined content of a string literal or a run of them: adjacent
// literals (Python implicit concatenation), `+`-joined literals, either in
// parentheses, comments between them read past. None when any part is not a
// literal; RUN_OVERFLOW when the run is longer than the bounds, so it is
// masked rather than judged piece by piece. Iterative, leftmost part first,
// so a deep `+` chain neither recurses nor costs more than one pass.
fn string_run(node: Node, src: &[u8]) -> Option<String> {
    const MAX_RUN_NODES: usize = 4 * MAX_RUN_PIECES;
    let mut joined = String::new();
    let mut stack = vec![node];
    let (mut visited, mut pieces) = (0, 0);
    while let Some(n) = stack.pop() {
        visited += 1;
        if visited > MAX_RUN_NODES {
            return Some(RUN_OVERFLOW.to_owned());
        }
        match n.ty() {
            b"string" | b"template_string" | b"encapsed_string" | b"string_literal" => {
                pieces += 1;
                if pieces <= MAX_RUN_PIECES {
                    joined.push_str(&literal_content(n.text(src)));
                }
            }
            b"concatenated_string" => stack.extend(n.children().into_iter().rev()),
            // A comment between the pieces ("u:"  # note\n "pw@h") adds
            // nothing to the joined text.
            b"comment" if visited > 1 => {}
            b"parenthesized_expression" => {
                let inner: Vec<_> = n
                    .children()
                    .into_iter()
                    .filter(|c| !matches!(c.ty(), b"(" | b")" | b"comment"))
                    .collect();
                match inner[..] {
                    [only] => stack.push(only),
                    _ => return None,
                }
            }
            b"binary_expression" | b"binary_operator" => {
                if trim(n.field(b"operator")?.text(src)) != b"+" {
                    return None;
                }
                stack.push(n.field(b"right")?);
                stack.push(n.field(b"left")?);
            }
            _ => return None,
        }
    }
    if pieces > MAX_RUN_PIECES {
        return Some(RUN_OVERFLOW.to_owned());
    }
    Some(joined)
}

// Whether a string run is replaced: it is under a credential name, or its
// joined text has a credential's shape or holds a credential line.
fn judged(named: bool, joined: &str) -> bool {
    (named && !joined.is_empty())
        || joined.contains(RUN_OVERFLOW)
        || secret_text(joined.as_bytes())
        || secret_lines(joined)
}

fn is_plus(node: Node, src: &[u8]) -> bool {
    matches!(node.ty(), b"binary_expression" | b"binary_operator")
        && node
            .field(b"operator")
            .is_some_and(|o| trim(o.text(src)) == b"+")
}

// The operands of a `+` chain in source order, descending only into nested
// `+` nodes, iteratively.
fn plus_operands(node: Node, src: &[u8]) -> Vec<Node> {
    let mut operands = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if is_plus(n, src) {
            if let (Some(left), Some(right)) = (n.field(b"left"), n.field(b"right")) {
                stack.push(right);
                stack.push(left);
                continue;
            }
        }
        operands.push(n);
    }
    operands
}

// An operand of a `+` chain that is a literal or a pure literal run in
// parentheses, with its joined text.
fn literal_operand(node: Node, src: &[u8]) -> Option<String> {
    match node.ty() {
        b"string"
        | b"template_string"
        | b"encapsed_string"
        | b"string_literal"
        | b"concatenated_string"
        | b"parenthesized_expression" => string_run(node, src),
        _ => None,
    }
}

// A literal's text without its prefix letters (r, b, f, u, …) and quotes.
fn literal_content(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(trim(text));
    let body = text.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    for quote in ["\"\"\"", "\'\'\'", "\"", "\'", "`"] {
        if let Some(inner) = body.strip_prefix(quote).and_then(|b| b.strip_suffix(quote)) {
            return inner.to_owned();
        }
    }
    body.to_owned()
}

/// Whether any line of text binds a credential-shaped name to a value that
/// reads as a credential: `NAME=value` (env, ini, properties, also after
/// `export`) or `name: value` (YAML, also as a `- ` list item). The value is
/// one token of token characters with at least one letter and one digit, so
/// `password: str` or `token=TOKEN` stay readable. internal/redact applies the
/// same rule (SecretLine).
pub(super) fn secret_lines(text: &str) -> bool {
    text.lines().any(|line| secret_line_value(line).is_some())
}

/// The byte range of the value a credential line binds, as secret_lines.
pub(super) fn secret_line_value(line: &str) -> Option<std::ops::Range<usize>> {
    let lead = line.len() - line.trim_start_matches([' ', '\t']).len();
    let mut rest = &line[lead..];
    let mut offset = lead;
    for prefix in ["- ", "export "] {
        if let Some(tail) = rest.strip_prefix(prefix) {
            offset += prefix.len();
            rest = tail;
        }
    }
    let name_len = rest
        .bytes()
        .take_while(|b| !b.is_ascii() || b.is_ascii_alphanumeric() || b"_.-".contains(b))
        .count();
    if name_len == 0 || !secret_name(&rest[..name_len]) {
        return None;
    }
    let after = &rest[name_len..];
    let spaced = after.trim_start_matches([' ', '\t']);
    let separator = match spaced.as_bytes().first() {
        Some(b'=') => 1,
        Some(b':') if spaced[1..].starts_with([' ', '\t']) => 1,
        _ => return None,
    };
    let value = spaced[separator..].trim_matches([' ', '\t', '\r']);
    // Quotes come off only as a matching pair, as in internal/redact.
    let value = match value.as_bytes() {
        [q @ (b'"' | b'\''), .., last] if value.len() >= 2 && last == q => {
            &value[1..value.len() - 1]
        }
        _ => value,
    };
    if !bare_credential(value) {
        return None;
    }
    let start = offset + name_len + (after.len() - spaced.len()) + separator;
    let start = start + line[start..].find(value)?;
    Some(start..start + value.len())
}

// A bare value that reads as a credential rather than a type, keyword or
// reference: token characters only, with a letter and a digit.
fn bare_credential(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._~+/=-!#%^&*@".contains(&b))
        && value.bytes().any(|b| b.is_ascii_alphabetic())
        && value.bytes().any(|b| b.is_ascii_digit())
}

/// Applies redact_defaults to declarations the regex recovery synthesized
/// (recovery::supplement), which have no row node: each is matched to the
/// function-like nodes that start on its first line.
pub(super) fn redact_supplemented(root: Node, src: &[u8], entities: &mut [Entity]) {
    if !entities.iter().any(|e| e.signature.contains('=')) {
        return;
    }
    let mut by_row: HashMap<usize, Vec<Node>> = HashMap::new();
    let mut stack = vec![(root, 0)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        if matches!(
            n.ty(),
            b"function_declaration"
                | b"function_expression"
                | b"function"
                | b"arrow_function"
                | b"generator_function"
                | b"generator_function_declaration"
                | b"method_definition"
        ) {
            let row = unsafe { ts_node_start_point(n).row as usize } + 1;
            by_row.entry(row).or_default().push(n);
        }
        stack.extend(n.children().into_iter().map(|c| (c, depth + 1)));
    }
    for nodes in by_row.values_mut() {
        nodes.sort_by_key(|n| n.start());
    }
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(
            src.iter()
                .enumerate()
                .filter(|(_, &b)| b == b'\n')
                .map(|(i, _)| i + 1),
        )
        .collect();
    for e in entities.iter_mut().filter(|e| e.signature.contains('=')) {
        // A recovered signature runs from the declaration to the end of its
        // first line (recovery::first_line), so the declaration starts where
        // that suffix does; its function is the first function-like node at
        // or after that byte on the row. One node per entity keeps a long
        // line of functions linear.
        let Some(&line_start) = line_starts.get(e.start_line.wrapping_sub(1)) else {
            continue;
        };
        let line_end = src[line_start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(src.len(), |end| line_start + end);
        let line = trim(&src[line_start..line_end]);
        let line_offset = line.as_ptr() as usize - src.as_ptr() as usize;
        let Some(declaration) = line
            .ends_with(e.signature.as_bytes())
            .then(|| line_offset + line.len() - e.signature.len())
        else {
            continue;
        };
        let nodes = by_row
            .get(&e.start_line)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let Some(&node) = nodes.get(nodes.partition_point(|n| n.start() < declaration)) else {
            continue;
        };
        // The raw line keeps its spacing, which the normalized default text
        // may not match, so the defaults are redacted on the normalized line;
        // it replaces the raw one only when something was redacted, and the
        // raw line stays the ID's signature.
        let mut probe = Entity {
            signature: normalize(&e.signature),
            ..Default::default()
        };
        redact_defaults(node, src, &mut probe);
        if probe.id_signature.is_some() {
            e.id_signature = Some(std::mem::replace(&mut e.signature, probe.signature).into());
        }
    }
}

// Whether a parameter default sits anywhere under node.
fn holds_default(node: Node, src: &[u8]) -> bool {
    let mut stack = vec![(node, 0)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            return true;
        }
        if depth > 0 && default_parts(n, src).is_some() {
            return true;
        }
        stack.extend(n.children().into_iter().map(|c| (c, depth + 1)));
    }
    false
}

// The name and value of a parameter default: Python `name=value` and
// `name: T = value`, JavaScript `name = value` (also inside a destructuring
// pattern), and TypeScript parameters with an initializer.
fn kotlin_comment(n: Node) -> bool {
    matches!(n.ty(), b"comment" | b"line_comment" | b"multiline_comment")
}

// Kotlin exposes the parameter and default as named siblings with an
// anonymous '=' between them. Only skip parsed comments, on either side.
fn kotlin_default(mut before: Node, src: &[u8]) -> Option<Node> {
    let mut assigned = false;
    loop {
        let next = before.sibling(true)?;
        match trim(&src[before.end()..next.start()]) {
            b"=" if !assigned => assigned = true,
            b"" => {}
            _ => return None,
        }
        if !kotlin_comment(next) {
            return assigned.then_some(next);
        }
        before = next;
    }
}

fn default_parts(n: Node, src: &[u8]) -> Option<(Node, Node)> {
    let (name, value) = match n.ty() {
        // PHP: function f($password = "…"), constructor promotion.
        b"simple_parameter" | b"property_promotion_parameter" => {
            (n.field(b"name")?, n.field(b"default_value")?)
        }
        // Kotlin: class Svc(val password: String = "…").
        // The default is the last child, after an `=` in the text.
        b"class_parameter" => {
            let before = n
                .children()
                .into_iter()
                .rev()
                .filter(|&c| !kotlin_comment(c))
                .nth(1)?;
            (n.child(b"simple_identifier")?, kotlin_default(before, src)?)
        }
        // Kotlin: fun f(token: String = "…"): the default follows the
        // parameter in the list after an `=`.
        b"parameter"
            if n.parent()
                .is_some_and(|p| p.ty() == b"function_value_parameters") =>
        {
            (
                n.child(b"simple_identifier").unwrap_or(n),
                kotlin_default(n, src)?,
            )
        }
        b"default_parameter" | b"typed_default_parameter" => {
            (n.field(b"name")?, n.field(b"value")?)
        }
        b"assignment_pattern" | b"object_assignment_pattern" => {
            (n.field(b"left")?, n.field(b"right")?)
        }
        b"required_parameter" | b"optional_parameter" => (n.field(b"pattern")?, n.field(b"value")?),
        _ => return None,
    };
    Some((name, value))
}

/// Neutralises, in a displayed signature, what changes how text is read
/// rather than what it says: a bidirectional control becomes U+FFFD (the
/// two-byte U+061C becomes `??`), and the angle brackets of a chat-template
/// control token (`<|name|>`, its full-width form, `<start_of_turn>`,
/// `<end_of_turn>`) become square brackets. Lengths are kept. The Go
/// quoted-source rewrite (internal/redact.Controls) applies the same rules.
pub(crate) fn neutralize_controls(text: &str) -> std::borrow::Cow<'_, str> {
    let bidi = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{61c}');
    if !text.contains('<') && !text.chars().any(bidi) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if let Some(n) = chat_token(rest) {
            out.push('[');
            out.push_str(&rest[1..n - 1]);
            out.push(']');
            i += n;
            changed = true;
            continue;
        }
        let c = rest.chars().next().unwrap();
        if bidi(c) {
            out.push_str(if c == '\u{61c}' { "??" } else { "\u{fffd}" });
            changed = true;
        } else {
            out.push(c);
        }
        i += c.len_utf8();
    }
    if changed {
        std::borrow::Cow::Owned(out)
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

// The byte length of a chat-template control token at the start of text.
fn chat_token(text: &str) -> Option<usize> {
    if !text.starts_with('<') {
        return None;
    }
    for fixed in ["<start_of_turn>", "<end_of_turn>"] {
        if text.starts_with(fixed) {
            return Some(fixed.len());
        }
    }
    for bar in ["|", "\u{ff5c}"] {
        let Some(body) = text[1..].strip_prefix(bar) else {
            continue;
        };
        // A token body is at most 64 bytes; looking no further keeps a run
        // of `<|` operators linear.
        let mut limit = body.len().min(64 + bar.len() + 1);
        while !body.is_char_boundary(limit) {
            limit -= 1;
        }
        let window = &body[..limit];
        let close = format!("{bar}>");
        let Some(end) = window.find(&close) else {
            continue;
        };
        if end == 0 || end > 64 || body[..end].contains([' ', '\t', '\r', '\n', '<', '>', '|']) {
            continue;
        }
        return Some(1 + bar.len() + end + bar.len() + 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signatures(path: &str, lang: &str, text: &str) -> Vec<(String, String)> {
        crate::syntax::parse(path, lang, text.as_bytes())
            .entities
            .into_iter()
            .map(|e| (e.name, e.signature))
            .collect()
    }

    // Values that look like credentials are composed at run time, so no
    // credential-shaped literal sits in the source.
    fn pw() -> String {
        ["hun", "ter", "PW", "9x7"].concat()
    }
    fn tok() -> String {
        ["tok", "ABCD", "1234zz"].concat()
    }
    fn url(userinfo: &str) -> String {
        format!(
            "{}://{}:{}@{}/app",
            "postgres", "app", userinfo, "db.example.invalid"
        )
    }

    #[test]
    fn python_defaults_are_redacted_by_name_and_by_shape() {
        let text = format!(
            "def connect(dsn=\"{}\", password=\"{}\", api_token='{}', retries=3):\n    return dsn\n\
             class Client:\n    def login(self, user=\"bob\", secret: str = \"{}\", *, timeout=5):\n        return user\n\
             def plain(name=\"hello\", url=\"https://example.invalid/x\", password=None, token=TOKEN):\n    return name\n",
            url(&pw()),
            pw(),
            tok(),
            tok(),
        );
        assert_eq!(
            signatures("app.py", "Python", &text),
            [
                (
                    "connect",
                    "def connect(dsn=<redacted>, password=<redacted>, api_token=<redacted>, retries=3)"
                ),
                ("Client", "class Client"),
                (
                    "Client.login",
                    "def login(self, user=\"bob\", secret: str = <redacted>, *, timeout=5)"
                ),
                (
                    "plain",
                    "def plain(name=\"hello\", url=\"https://example.invalid/x\", password=None, token=TOKEN)"
                ),
            ]
            .map(|(n, s)| (n.to_owned(), s.to_owned()))
        );
    }

    #[test]
    fn only_literal_keys_join_adjacent_surrogate_escapes() {
        for key in [
            r"a\uD801\uDC00z",
            r"a\u{D801}\u{DC00}z",
            r"a\u{10400}z",
            "a\\uD801\\\n\\uDC00z",
        ] {
            assert_eq!(super::unescape_js_literal(key).as_deref(), Some("a𐐀z"));
        }
        for key in [r"\uD801", r"\uDC00", r"\uD801\u0041", r"\uD801\u{1DC00}"] {
            assert_eq!(super::unescape_js_literal(key), None);
        }
        assert_eq!(super::unescape_js_name(r"\uD801\uDC00"), None);
    }

    #[test]
    fn javascript_and_typescript_defaults_are_redacted() {
        let js = format!(
            "function connect(password = \"{}\", token = '{}', retries = 3) {{ return password; }}\n\
             const login = (url = \"{}\", name = \"ok\") => url;\n\
             class Api {{ call(apiKey = `{}`, mode = \"fast\") {{ return mode; }} }}\n\
             function open({{ secret = \"{}\", host = \"h\" }} = {{}}) {{ return host; }}\n",
            pw(),
            tok(),
            url(&pw()),
            tok(),
            pw(),
        );
        let got = signatures("app.js", "JavaScript", &js);
        let all: Vec<_> = got.into_iter().map(|(_, s)| s).collect();
        let all = all.join("\n");
        assert!(!all.contains(&pw()) && !all.contains(&tok()), "{all}");
        assert!(
            all.contains("password = <redacted>, token = <redacted>, retries = 3"),
            "{all}"
        );
        assert!(all.contains("(url = <redacted>, name = \"ok\")"), "{all}");
        assert!(
            all.contains("call(apiKey = <redacted>, mode = \"fast\")"),
            "{all}"
        );
        assert!(all.contains("secret = <redacted>, host = \"h\""), "{all}");

        let ts = format!(
            "export function connect(password: string = \"{}\", port: number = 5432): void {{}}\n\
             function maybe(token?: string, name: string = \"x\") {{}}\n",
            pw()
        );
        let got = signatures("app.ts", "TypeScript", &ts);
        let all: Vec<_> = got.into_iter().map(|(_, s)| s).collect();
        let all = all.join("\n");
        assert!(!all.contains(&pw()), "{all}");
        assert!(
            all.contains("password: string = <redacted>, port: number = 5432"),
            "{all}"
        );
        assert!(all.contains("name: string = \"x\""), "{all}");
    }

    #[test]
    fn multi_line_defaults_are_redacted() {
        let key = format!("{} RSA {}", "-----BEGIN", "PRIVATE KEY-----");
        let text = format!(
            "def f(password=\"\"\"{}\n{}\"\"\", pem='''{}\nQQQQ''', dsn=\"\"\"\n  {}:{}@tcp(h)/db\"\"\", note=\"\"\"a\nb\"\"\"):\n    pass\n",
            pw(),
            tok(),
            key,
            "app",
            pw()
        );
        let got = signatures("m.py", "Python", &text);
        assert_eq!(
            got[0].1,
            "def f(password=<redacted>, pem=<redacted>, dsn=<redacted>, note=\"\"\"a b\"\"\")"
        );
        let js = format!(
            "function g(token = `\n{}\n`, url = `\n{}\n`) {{}}\n",
            tok(),
            url(&pw())
        );
        let got = signatures("m.js", "JavaScript", &js);
        assert_eq!(got[0].1, "function g(token = <redacted>, url = <redacted>)");
    }

    #[test]
    fn a_readable_default_holding_a_later_default_text_is_not_matched() {
        // The readable note mentions `password="demo"`; the real default
        // after it is the one redacted, and the fixture value is gone.
        let text = format!(
            "def f(note='password=\"demo\"', password=\"{}\"):\n    pass\n",
            pw()
        );
        let got = signatures("n.py", "Python", &text);
        assert_eq!(
            got[0].1,
            "def f(note='password=\"demo\"', password=<redacted>)"
        );
        let js = format!(
            "function g(label = 'token = \"demo\"', token = \"{}\") {{}}\n",
            tok()
        );
        let got = signatures("n.js", "JavaScript", &js);
        assert_eq!(
            got[0].1,
            "function g(label = 'token = \"demo\"', token = <redacted>)"
        );
    }

    #[test]
    fn defaults_inside_a_readable_lambda_or_arrow_default_are_redacted() {
        let text = format!(
            "def f(cb=lambda password=\"{}\": 0, n=1):\n    pass\n",
            pw()
        );
        let got = signatures("l.py", "Python", &text);
        assert!(!got[0].1.contains(&pw()), "{}", got[0].1);
        assert!(got[0].1.contains("password=<redacted>"), "{}", got[0].1);
        let js = format!(
            "function g(cb = (token = \"{}\") => 0, n = 1) {{}}\n",
            tok()
        );
        let got = signatures("l.js", "JavaScript", &js);
        let all: Vec<_> = got.into_iter().map(|(_, s)| s).collect();
        let all = all.join("\n");
        assert!(!all.contains(&tok()), "{all}");
        assert!(all.contains("token = <redacted>"), "{all}");
    }

    #[test]
    fn redaction_keeps_ids_and_change_detection() {
        // Two definitions of one name are told apart by a digest of the
        // signature. It is taken over the source as written, so the IDs do
        // not move when the displayed values are redacted.
        let text = format!(
            "def f(password=\"{}\"):\n    pass\ndef f(password=\"{}\"):\n    pass\n",
            pw(),
            tok()
        );
        let parsed = crate::syntax::parse("dup.py", "Python", text.as_bytes());
        let [a, b] = &parsed.entities[..] else {
            panic!()
        };
        assert_eq!(a.signature, b.signature);
        assert_ne!(a.id_signature, b.id_signature);
        assert_eq!(
            a.id_signature.as_deref(),
            Some(format!("def f(password=\"{}\")", pw()).as_str())
        );
    }

    #[test]
    fn renamed_credential_defaults() {
        for (path, language) in [("test.js", "JavaScript"), ("test.ts", "TypeScript")] {
            for property in [
                "contraseña",
                "пароль",
                "password",
                "dbpassword",
                "ｄｂｐａｓｓｗｏｒｄ",
                "dbpasswor\u{301}d",
                "\"비밀번호\"",
                "[\"密码\"]",
            ] {
                let source = format!(
                    "function open({{ {property} /* alias */: local = '{p}', other: token = '{t}', \
                     {property}: {{ field: nested = '{p}' }} = {{}}, token_type: kind = 'basic', \
                     display: label = 'public' }}) {{}}",
                    p = pw(),
                    t = tok(),
                );
                let sigs = signatures(path, language, &source);
                let sig = &sigs.iter().find(|(name, _)| name == "open").unwrap().1;
                assert!(
                    !sig.contains(&pw()) && !sig.contains(&tok()),
                    "{path} {property}"
                );
                assert_eq!(sig.matches(REDACTED).count(), 3, "{path} {property}");
                assert!(
                    sig.contains("basic") && sig.contains("public"),
                    "{path} {property}"
                );
            }
        }
    }

    #[test]
    fn destructured_defaults_only_mask_bound_values() {
        for (path, language) in [("test.js", "JavaScript"), ("test.ts", "TypeScript")] {
            for (case, args) in [
                (
                    "missing",
                    "{password, region} = {region: 'west'}, token = 'VALUE'",
                ),
                (
                    "sibling",
                    "{password, region} = {region: 'west', password: 'VALUE'}",
                ),
                (
                    "alias",
                    "{source: password, region} = {region: 'west', source: 'VALUE'}",
                ),
                (
                    "default",
                    "{password: local = 'VALUE', region} = {region: 'west'}",
                ),
                ("array", "[token, region] = ['VALUE', 'west']"),
                (
                    "parentheses",
                    "[mode, password] = (/* before */ (['west', 'VALUE']))",
                ),
                (
                    "wrapped",
                    "{entry: [mode, contraseña]} = {entry: cfg ?? (['west', 'VALUE'])}",
                ),
                (
                    "left",
                    "[region, password] = enabled ? ['west', 'VALUE'] : other",
                ),
                (
                    "right",
                    "{key: пароль, region} = enabled ? {region: 'west'} : {key: 'VALUE'}",
                ),
                ("or", "[region, password] = cfg || ['west', 'VALUE']"),
                (
                    "fallback",
                    "[region, password] = get() ?? ['west', 'VALUE']",
                ),
                ("opaque", "[token, type] = build('VALUE'), region = 'west'"),
                ("call", "{password, mode} = build('VALUE'), region = 'west'"),
                ("key", "{password: local} = build('VALUE'), region = 'west'"),
                (
                    "ordinary",
                    "[password_length] = build('west'), token = 'VALUE'",
                ),
                (
                    "hole",
                    "[, /* , */ password, region] = ['first', 'VALUE', 'west']",
                ),
                (
                    "nested",
                    "{cfg: [mode, password]} = {cfg: ['west', 'VALUE']}",
                ),
            ] {
                let source = format!("function open({}) {{}}", args.replace("VALUE", &pw()));
                let sigs = signatures(path, language, &source);
                let sig = &sigs.iter().find(|(name, _)| name == "open").unwrap().1;
                assert!(
                    !sig.contains(&pw())
                        && sig.contains("west")
                        && sig.matches(REDACTED).count() == 1,
                    "{path} {case}"
                );
            }
        }
    }

    #[test]
    fn kotlin_commented_defaults() {
        for header in [
            "fun openConfig(пароль: String // note\n = \"VALUE\", mode: String = \"west\") {}",
            "fun openConfig(пароль: String = // note\n \"VALUE\", mode: String = \"west\") {}",
            "class Config(val пароль: String /**/ = // note\n \"VALUE\", val mode: String = \"west\")",
        ] {
            let source = header.replace("VALUE", &pw());
            let sigs = signatures("test.kt", "Kotlin", &source);
            assert!(sigs.iter().any(|(_, sig)| sig.contains("west") && sig.contains(REDACTED)));
            assert!(sigs.iter().all(|(_, sig)| !sig.contains(&pw())));
        }
    }

    #[test]
    fn multilingual_names() {
        // Both engines must honor every entry of the shared vocabulary.
        let rules: NameRules = serde_json::from_str(NAME_RULES).unwrap();
        for qualifier in &rules.qualifiers {
            assert!(
                !secret_name(&format!("client_secret_{qualifier}")),
                "{qualifier}"
            );
            assert!(
                secret_name(&format!("client_secret_{qualifier}_token_dev")),
                "{qualifier}"
            );
        }
        for term in &rules.metadata {
            assert!(!secret_name(&format!("db_{term}")), "{term}");
        }
        for suffix in &rules.suffixes {
            assert!(
                secret_name(&format!("client{}", suffix.replace('_', ""))),
                "{suffix}"
            );
        }
        for term in rules.nouns.iter().chain(&rules.suffixes) {
            assert!(secret_name(&term.to_uppercase()), "{term}");
            assert!(secret_name(&format!("db_{term}_prod")), "{term}");
        }
        #[derive(serde::Deserialize)]
        struct Pattern {
            case: String,
            args: String,
            #[serde(default)]
            typescript: bool,
        }
        #[derive(serde::Deserialize)]
        struct Cases {
            patterns: Vec<Pattern>,
            masked: Vec<String>,
            raw: Vec<String>,
            readable: Vec<String>,
        }
        let cases: Cases = serde_json::from_str(include_str!(
            "../../../../internal/redact/testdata/credential-name-cases.json"
        ))
        .unwrap();
        assert!(!cases.masked.is_empty() && !cases.raw.is_empty() && !cases.readable.is_empty());
        assert!(!cases.patterns.is_empty());
        for c in cases.patterns {
            for (path, language) in [("case.js", "JavaScript"), ("case.ts", "TypeScript")] {
                if c.typescript && language == "JavaScript" {
                    continue;
                }
                let args = c
                    .args
                    .replace("VALUE", &format!("'{}'", pw()))
                    .replace("CONTROL", "'west'");
                let src = format!("function open({args}) {{}}");
                let sigs = signatures(path, language, &src);
                let sig = &sigs.iter().find(|(name, _)| name == "open").unwrap().1;
                assert!(
                    !sig.contains(&pw())
                        && sig.contains("west")
                        && sig.matches(REDACTED).count() == c.args.matches("VALUE").count(),
                    "{path} {}",
                    c.case
                );
            }
        }
        // Legacy ASCII folding also applies before Unicode composition.
        for name in &cases.raw {
            assert!(secret_name(name), "{name}");
        }
        for name in rules
            .nouns
            .iter()
            .chain(&rules.suffixes)
            .chain(&cases.masked)
            .map(String::as_str)
        {
            for form in [
                name.nfc().collect::<String>(),
                name.nfd().collect(),
                name.nfkc().collect(),
                name.nfkd().collect(),
            ] {
                assert!(secret_name(&form), "{form}");
                assert!(secret_lines(&format!("export {form}={}", pw())), "{form}");
            }
        }
        for name in &cases.readable {
            for form in [
                name.nfc().collect::<String>(),
                name.nfd().collect(),
                name.nfkc().collect(),
                name.nfkd().collect(),
            ] {
                assert!(!secret_name(&form), "{form}");
            }
        }
    }

    // The case table internal/redact's tests also run, so the Go and Rust
    // rules cannot drift apart unnoticed.
    #[test]
    fn shared_secret_cases() {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../internal/redact/testdata/secret-cases.json"
        ))
        .unwrap();
        let strings = |key: &str| -> Vec<String> {
            cases[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect()
        };
        let texts = |key: &str| -> Vec<String> {
            cases[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|parts| {
                    parts
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| p.as_str().unwrap())
                        .collect()
                })
                .collect()
        };
        for name in strings("secret_names") {
            assert!(secret_name(&name), "{name}");
        }
        for name in strings("plain_names") {
            assert!(!secret_name(&name), "{name}");
        }
        for (case, text) in texts("secret_texts").iter().enumerate() {
            assert!(secret_text(text.as_bytes()), "secret text case {case}");
        }
        for (case, text) in texts("plain_texts").iter().enumerate() {
            assert!(!secret_text(text.as_bytes()), "plain text case {case}");
        }
        let controls = cases["controls"].as_array().unwrap();
        assert!(!controls.is_empty());
        for case in controls {
            let (input, want) = (case["in"].as_str().unwrap(), case["want"].as_str().unwrap());
            assert_eq!(neutralize_controls(input), want, "{input:?}");
        }
    }

    #[test]
    fn controls_are_neutralised_in_place() {
        let text = "def f(m=\"<|im_start|>x<|im_end|>\", t=\"<start_of_turn>\") # \u{202e}r\u{202c} \u{61c} <\u{ff5c}a\u{ff5c}>";
        let got = neutralize_controls(text);
        assert_eq!(
            got,
            "def f(m=\"[|im_start|]x[|im_end|]\", t=\"[start_of_turn]\") # \u{fffd}r\u{fffd} ?? [\u{ff5c}a\u{ff5c}]"
        );
        assert_eq!(got.len(), text.len());
        for plain in [
            "a < b || c > d",
            "x <| y",
            "<s>strike</s>",
            "<|not a token|>",
            "caf\u{e9} \u{5d0}",
            "<|\u{e9}\u{e9}",
        ] {
            assert_eq!(neutralize_controls(plain), plain);
        }
        let run = "<|".repeat(1 << 19);
        assert_eq!(neutralize_controls(&run).len(), run.len());
    }

    // The bindings and line tables internal/redact also runs on quoted
    // source (TestSharedBindingCases): each case's composed secret is gone
    // from every signature, and its keep strings that a signature carries
    // are still there.
    #[test]
    fn shared_binding_cases() {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../internal/redact/testdata/secret-cases.json"
        ))
        .unwrap();
        let secret: String = cases["secret_parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        // {P}: a credential value with no credential shape.
        let plain: String = cases["plain_secret_parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        assert!(!plain.is_empty() && !secret_text(plain.as_bytes()));
        let bindings = cases["bindings"].as_array().unwrap();
        assert!(!bindings.is_empty());
        for case in bindings {
            let name = case["name"].as_str().unwrap();
            // YAML records come from the yaml module and carry no defaults,
            // and a case with no language is a file the engine does not
            // parse: those exercise the quoted-source half only.
            if case["lang"] == "YAML" || case["lang"] == "" {
                continue;
            }
            let source = case["source"]
                .as_str()
                .unwrap()
                .replace("{S}", &secret)
                .replace("{P}", &plain);
            // An encoded case goes through the engine's own decoder first.
            let bytes = match case["encoding"].as_str() {
                Some("utf-16le") => {
                    let mut out = vec![0xFF, 0xFE];
                    for unit in source.encode_utf16() {
                        out.extend_from_slice(&unit.to_le_bytes());
                    }
                    crate::encoding::decode(&out).unwrap().unwrap()
                }
                Some("windows-1252") => {
                    let out: Vec<u8> = source.chars().map(|c| c as u32 as u8).collect();
                    crate::encoding::decode(&out).unwrap().unwrap()
                }
                _ => source.as_bytes().to_vec(),
            };
            let parsed = crate::syntax::parse(
                case["file"].as_str().unwrap(),
                case["lang"].as_str().unwrap(),
                &bytes,
            );
            let all: Vec<_> = parsed
                .entities
                .iter()
                .map(|e| e.signature.as_str())
                .collect();
            let all = all.join("\n");
            assert!(
                !all.contains(&secret) && !all.contains(&plain),
                "{name}: the secret survives in a signature"
            );
            // Keep strings are checked where records show defaults.
            let shows_defaults = ["Python", "JavaScript", "TypeScript", "HCL", "Kotlin", "PHP"]
                .contains(&case["lang"].as_str().unwrap());
            for keep in case["keep"].as_array().unwrap() {
                let keep = keep.as_str().unwrap();
                if shows_defaults
                    && source
                        .lines()
                        .next()
                        .is_some_and(|first| first.contains(keep))
                {
                    assert!(all.contains(keep), "{name}: lost {keep:?} in {all}");
                }
            }
        }
        for (case, line) in cases["secret_lines"].as_array().unwrap().iter().enumerate() {
            let line = line.as_str().unwrap().replace("{S}", &secret);
            assert!(secret_lines(&line), "secret line case {case}");
        }
        for line in cases["plain_lines"].as_array().unwrap() {
            assert!(!secret_lines(line.as_str().unwrap()), "{line}");
        }
    }

    #[test]
    fn recovered_anonymous_default_export_is_redacted() {
        let text = format!(
            "export default function(password = \"{}\", mode = \"fast\") {{}}\n",
            pw()
        );
        let got = signatures("widget.js", "JavaScript", &text);
        let all: Vec<_> = got.into_iter().map(|(_, s)| s).collect();
        let all = all.join("\n");
        assert!(!all.contains(&pw()), "{all}");
        assert!(all.contains("password = <redacted>"), "{all}");
        assert!(all.contains("mode = \"fast\""), "{all}");
    }

    #[test]
    fn recovered_default_export_after_other_code_on_its_line_is_redacted() {
        let text = format!(
            "foo(() => 0); export default function(password = \"{}\") {{}}\n",
            pw()
        );
        let got = signatures("late.js", "JavaScript", &text);
        let all: Vec<_> = got.into_iter().map(|(_, s)| s).collect();
        let all = all.join("\n");
        assert!(!all.contains(&pw()), "{all}");
        let long = format!(
            "{}export default function(password = \"{}\") {{}}\n",
            "foo(() => 0); ".repeat(6_000),
            pw()
        );
        let got = signatures("long.js", "JavaScript", &long);
        let all: Vec<_> = got.into_iter().map(|(_, s)| s).collect();
        assert!(!all.join("\n").contains(&pw()));
    }

    #[test]
    fn recovered_signature_with_irregular_spacing_redacts_every_default() {
        let text = format!(
            "export default function(password = \"{}\", token  =  \"{}\") {{}}\n",
            pw(),
            tok()
        );
        let got = signatures("spaced.js", "JavaScript", &text);
        let all: Vec<_> = got.into_iter().map(|(_, s)| s).collect();
        let all = all.join("\n");
        assert!(!all.contains(&pw()) && !all.contains(&tok()), "{all}");
    }

    #[test]
    fn deep_literal_chains_neither_recurse_nor_go_quadratic() {
        // 50k-term chains: a recursive or per-level rescan would overflow the
        // stack or not finish in the test's time.
        for chain in [
            format!("def f(x={}\"a\"):\n    pass\n", "\"a\"+".repeat(50_000)),
            format!("def f(x=y+{}\"a\"):\n    pass\n", "\"a\"+".repeat(50_000)),
            format!(
                "function f(x = {}\"a\"{}) {{}}\n",
                "(".repeat(2_000),
                ")".repeat(2_000)
            ),
            // || and or chains with no credential read: flattened once, not
            // once per link.
            format!("function f(x = {}a) {{}}\n", "a || ".repeat(50_000)),
            format!("def f(x={}a):\n    pass\n", "a or ".repeat(50_000)),
            // A recovered default export followed, on its own line, by many
            // small functions: one match per entity, not one per function.
            format!(
                "export default function(a = 1) {{}} {}\n",
                "const g = (b = 2) => b; ".repeat(20_000)
            ),
        ] {
            // Keep the other language's malformed-input crash probe too.
            // For the intended grammar, returning an empty parse early would
            // otherwise look just as good as handling the entire chain.
            let python = chain.starts_with("def ");
            for (path, lang) in [("deep.py", "Python"), ("deep.js", "JavaScript")] {
                let parsed = crate::syntax::parse(path, lang, chain.as_bytes());
                if (lang == "Python") == python {
                    let want = if chain.starts_with("export ") {
                        "g"
                    } else {
                        "f"
                    };
                    assert!(
                        parsed.entities.iter().any(|e| e.name == want),
                        "lost {want} in {lang} input beginning {:?}",
                        &chain[..32]
                    );
                }
            }
        }
    }

    #[test]
    fn long_runs_stay_linear() {
        // A quadratic scan of these would not finish in the test's time.
        for run in ["://", "\"", "\n", "a:", "-----BEGIN"] {
            let text = run.repeat((1 << 20) / run.len());
            assert!(!secret_text(text.as_bytes()), "run {run:?}");
        }
    }

    #[test]
    fn value_shapes() {
        let secret = [
            url(&pw()),
            url(&["pa/ss", "WORD", "q"].concat()),
            format!(
                "\"{}:{}@tcp({}:3306)/app\"",
                "app",
                pw(),
                "db.example.invalid"
            ),
            format!("'{}:{}@{}'", "app", pw(), "db.example.invalid"),
            format!("x {}{}", "gh", "p_0123456789abcdefghijklmnopqrstuvwxyz"),
            format!("{}{}", "AK", "IA0123456789ABCDEF"),
            format!("{} RSA {}", "-----BEGIN", "PRIVATE KEY-----"),
        ];
        // Messages name the case by position: the values stay out of logs.
        for (case, text) in secret.iter().enumerate() {
            assert!(
                secret_text(text.as_bytes()),
                "credential-shaped case {case}"
            );
        }
        for text in [
            "https://example.invalid/x",
            "git::ssh://git@github.com/org/x.git",
            "https://user@example.invalid/path",
            "https://host.example.invalid:8080/@scope/pkg",
            "https://api.example.invalid/v1?user=a:b",
            "\"mailto:team@example.invalid\"",
            "\"localhost:8080@x\"",
            "\"user@example.invalid\"",
            "ghp_short",
            "MYAKIA0123456789ABCDEF",
        ] {
            assert!(!secret_text(text.as_bytes()), "{text}");
        }
    }
}
