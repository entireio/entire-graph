//! Position-preserving parser input rewrites. All extraction still uses the
//! original bytes, so each match must preserve offsets and line endings.
use super::Node;
use crate::next::pattern::bytes::Regex;
use std::sync::LazyLock;

macro_rules! pattern {
    ($id:ident, $pat:literal) => {
        static $id: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!("(?-u)", $pat)));
    };
}
pattern!(
    BARE_IMPORT,
    r#"(import\([ \t]*(?:"[^"\n]*"|'[^'\n]*')[ \t]*\))[ \t]*[.\[]"#
);
pattern!(
    TYPE_IMPORT,
    r#"typeof[ \t\r\n]+import\([ \t\r\n]*(?:"(?:\\[^\r\n]|[^"\\\r\n])*"|'(?:\\[^\r\n]|[^'\\\r\n])*')[ \t\r\n]*\)"#
);
pattern!(UNIQUE, r"<[ \t]*(unique)[ \t]*[.\[),;]");
pattern!(EXPORT, r"(?m)^(\s*export\s+)(type)(\s+\*)");
pattern!(KEYWORD, r"^(\s*)in((?:_[A-Za-z0-9_]*)?\??\s*:)");
pattern!(ACCESSOR, r"(\bstatic\s+accesso)r(\s*\()");
pattern!(
    REFERENCE,
    r"^&(#([xX][0-9a-fA-F]{1,6}|[0-9]{1,5})|[A-Za-z]{1,30});"
);

/// How a grammar that rejects some identifier characters must see them.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Names {
    /// OCaml accepts no letter outside ASCII: ASCII letters of the same width.
    Ascii,
    /// SQL, Elixir and Kotlin accept Latin-1 and Latin Extended-A letters:
    /// other characters become `é` (or `É`) and ASCII filler, so a masked
    /// name still holds a non-ASCII letter and cannot form an ASCII token.
    Latin,
    /// SQL is masked as Latin, except dollar-quoted strings, tags included:
    /// `$ж$` must not become another string's `$é$`.
    Sql,
    /// Haskell layout and Scala 3 indentation measure columns in characters:
    /// one letter those grammars accept, of the same UTF-8 width and case.
    Columns,
    /// Ruby accepts every lowercase name but reads constants from ASCII
    /// capitals: only a capital that starts a word is replaced.
    Constants,
}

/// The mask a grammar needs, or None when it accepts every identifier.
pub(super) fn names_for(lang: super::Language) -> Option<Names> {
    use super::Language::*;
    match lang {
        OCaml => Some(Names::Ascii),
        Sql => Some(Names::Sql),
        Elixir | Kotlin => Some(Names::Latin),
        Haskell | Scala => Some(Names::Columns),
        Ruby => Some(Names::Constants),
        _ => None,
    }
}

// Replace the identifier characters a pinned grammar rejects with characters
// it accepts, of the same UTF-8 width, so the tree keeps every name and every
// byte offset; extraction reads the original. A character literal (`'é'`,
// Ruby and Elixir `?é`) holds exactly one character, so it is left alone.
pub(super) fn identifiers(src: &mut [u8], names: Names) {
    // Bodies come in source order, so one advancing index finds the next.
    let protected = literal_bodies(src, names);
    let mut next = 0;
    let mut i = 0;
    while i < src.len() {
        if src[i].is_ascii() {
            i += 1;
            continue;
        }
        while protected.get(next).is_some_and(|r| r.end <= i) {
            next += 1;
        }
        if let Some(r) = protected.get(next).filter(|r| r.contains(&i)) {
            i = r.end;
            continue;
        }
        let len = match src[i] {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => 1,
        };
        let c = src
            .get(i..i + len)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| text.chars().next());
        let Some(c) = c.filter(|&c| unicode_ident::is_xid_continue(c)) else {
            i += 1;
            continue;
        };
        let before = i.checked_sub(1).map(|j| src[j]);
        let after = src.get(i + len).copied();
        let word = |b: Option<u8>| {
            b.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii())
        };
        let quoted = before == Some(b'\'') && after == Some(b'\'');
        let question =
            before == Some(b'?') && !word(i.checked_sub(2).map(|j| src[j])) && !word(after);
        let upper = c.is_uppercase();
        let accepted = match names {
            Names::Ascii => false,
            Names::Latin | Names::Sql => ('\u{c0}'..='\u{17f}').contains(&c),
            Names::Columns => false,
            Names::Constants => !upper || word(before),
        };
        if quoted || question || accepted {
            i += len;
            continue;
        }
        let span = &mut src[i..i + len];
        match names {
            Names::Ascii => {
                span[0] = if upper { b'X' } else { b'x' };
                span[1..].fill(b'x');
            }
            Names::Latin | Names::Sql => {
                (if upper { '\u{c9}' } else { '\u{e9}' }).encode_utf8(span);
                span[2..].fill(b'x');
            }
            Names::Columns => {
                let letter = match (len, upper) {
                    (2, false) => '\u{e9}',
                    (2, true) => '\u{c9}',
                    (3, false) => '\u{ff41}',
                    (3, true) => '\u{ff21}',
                    (_, false) => '\u{10428}',
                    (_, true) => '\u{10400}',
                };
                letter.encode_utf8(span);
            }
            Names::Constants => {
                span[0] = b'X';
                if len >= 3 {
                    '\u{e9}'.encode_utf8(&mut span[1..]);
                    span[3..].fill(b'x');
                } else {
                    span[1] = b'x';
                }
            }
        }
        i += len;
    }
}

// Literal bodies that end at a word: Ruby heredocs end at a line holding
// their terminator, and OCaml quoted strings `{id|...|id}` at `|id}`. A stand-in
// of ASCII letters inside such a body could spell that word, so bodies are
// never masked. Other masked grammars keep a non-ASCII letter in every
// stand-in, which no such terminator can contain. A Ruby `<<` right after a
// name, digit or closing bracket is a shift or append, and an opener whose
// terminator never comes protects nothing. Bodies are returned in order.
fn literal_bodies(src: &[u8], names: Names) -> Vec<std::ops::Range<usize>> {
    static HEREDOC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<<([~-]?)(?:"([^"\r\n]+)"|'([^'\r\n]+)'|`([^`\r\n]+)`|([A-Za-z_]\w*))"#)
    });
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([a-z_]*)\|"));
    let mut bodies = Vec::new();
    match names {
        Names::Constants => {
            // Openers on one line take their bodies in order from the next.
            let mut pending: std::collections::VecDeque<(bool, &[u8])> = Default::default();
            let mut start = 0;
            let mut body = None;
            for line in src.split_inclusive(|&b| b == b'\n') {
                let end = start + line.len();
                let text = line.strip_suffix(b"\n").unwrap_or(line);
                let text = text.strip_suffix(b"\r").unwrap_or(text);
                if let Some(&(indented, word)) = pending.front() {
                    let body_start = *body.get_or_insert(start);
                    let candidate = if indented { text.trim_ascii() } else { text };
                    if candidate == word {
                        bodies.push(body_start..start);
                        pending.pop_front();
                        body = None;
                    }
                } else {
                    for cap in HEREDOC.captures_iter(text) {
                        let Some(cap_match0) = cap.get(0) else {
                            continue;
                        };
                        let at = cap_match0.start();
                        let operand = at.checked_sub(1).map(|j| text[j]).is_some_and(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'_' | b')' | b']' | b'}')
                        });
                        if operand {
                            continue;
                        }
                        let Some(word) = (2..=5).find_map(|g| cap.get(g)).map(|m| m.as_bytes())
                        else {
                            continue;
                        };
                        pending.push_back((!cap[1].is_empty(), word));
                    }
                }
                start = end;
            }
        }
        Names::Ascii => {
            let mut at = 0;
            while let Some(cap) = QUOTED.captures_at(src, at) {
                let (Some(open), Some(delimiter)) = (cap.get(0), cap.get(1)) else {
                    break;
                };
                let close = [b"|", delimiter.as_bytes(), b"}"].concat();
                let Some(p) = src[open.end()..]
                    .windows(close.len())
                    .position(|w| w == close.as_slice())
                else {
                    break;
                };
                bodies.push(open.end()..open.end() + p);
                at = open.end() + p + close.len();
            }
        }
        Names::Sql => bodies = sql_dollar_quotes(src),
        Names::Latin | Names::Columns => {}
    }
    bodies
}

pattern!(COMMAND, r"\$\{[A-Za-z_][A-Za-z0-9_]*:\+[^}\n;]+;[^}\n]*\}");
pattern!(
    SUBSTRING,
    r"\$\{[A-Za-z_][A-Za-z0-9_]*:[ \t]*[^-=+?}\n][^}\n]*\}"
);
pattern!(VARIABLE, r"\$[A-Za-z_][A-Za-z0-9_]*");
pattern!(SPLICE, r#"\[ [^\]\[\n]+ ("\$@") \]"#);
pattern!(DUPLEX, r"[0-9]<>");
pattern!(BASE, r"\b([0-9]+#)[0-9a-zA-Z_$]");
pattern!(
    GLOB,
    r"\$\{(?:\([^}\n]*\))?[@A-Za-z_][^}\n]*:#\([^}\n]*\)\}"
);
pattern!(NESTED, r"\$\{#[^}\n]*\$\{[^}\n]+\}[^}\n]*\}");
pattern!(HEREDOC, r#"<<-?['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?\|"#);

fn pad(span: &mut [u8], replacement: &[u8]) {
    let len = span.len().min(replacement.len());
    span[..len].copy_from_slice(&replacement[..len]);
    span[len..].fill(b' ');
}

fn replace(src: &mut [u8], re: &Regex, rep: &[u8]) {
    let positions: Vec<_> = re.find_iter(src).map(|m| m.range()).collect();
    for pos in positions {
        pad(&mut src[pos], rep)
    }
}

pattern!(CFG_HINT, r"\bcfg_[A-Za-z0-9_]*\s*!\s*\{");
pattern!(CFG_NAME, r"^cfg_[A-Za-z0-9_]*$");
pattern!(CFG_IF, r"^\s*if\b");

fn blank(src: &mut [u8]) {
    for b in src {
        if !matches!(*b, b'\n' | b'\r') {
            *b = b' '
        }
    }
}

pattern!(
    OBJC_AUDIT,
    r"^NS_(?:ASSUME_NONNULL_(?:BEGIN|END)|HEADER_AUDIT_(?:BEGIN|END)\s*\([^)]*\))$"
);

#[path = "../lang/data/preprocess.rs"]
mod data_preprocess;
use self::data_preprocess::sql_dollar_quotes;

#[path = "../lang/dart/preprocess.rs"]
mod dart_preprocess;
pub(super) use self::dart_preprocess::{dart, dart_patterns};

#[path = "../lang/javascript/preprocess.rs"]
mod javascript_preprocess;
pub(super) use self::javascript_preprocess::{jsx, typescript, typescript_source};

#[path = "../lang/shell/preprocess.rs"]
mod shell_preprocess;
use self::shell_preprocess::first_token;
pub(super) use self::shell_preprocess::{bash, zsh};

#[path = "../lang/rust/preprocess.rs"]
mod rust_preprocess;
pub(super) use self::rust_preprocess::{rust, rust_with_tree};

#[path = "../lang/c_family/preprocess.rs"]
mod c_family_preprocess;
pub(super) use self::c_family_preprocess::objc;

#[path = "../lang/dotnet/preprocess.rs"]
mod dotnet_preprocess;
pub(super) use self::dotnet_preprocess::{csharp, fsharp};
pub(crate) use self::dotnet_preprocess::{fsharp_calls, fsharp_direct};

#[path = "../lang/jvm/preprocess.rs"]
mod jvm_preprocess;
pub(super) use self::jvm_preprocess::{java, kotlin, kotlin_lost};

#[path = "../lang/functional/preprocess.rs"]
mod functional_preprocess;
pub(super) use self::functional_preprocess::ocaml_interface;

#[path = "../lang/swift/preprocess.rs"]
mod swift_preprocess;
pub(super) use self::swift_preprocess::swift;

#[path = "../lang/php/preprocess.rs"]
mod php_preprocess;
pub(super) use self::php_preprocess::{php, php_blank_code, php_blank_comments};

#[cfg(test)]
pub(super) use jvm_preprocess::kotlin_runs;
