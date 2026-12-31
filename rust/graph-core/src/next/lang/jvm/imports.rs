//! Java class headers and static imports, read once from masked source so
//! that comments, strings and annotations never declare a supertype or an
//! import. Static-import binding, the static-import superclass walk and the
//! INHERITS/IMPLEMENTS bases of a Java class all read them here.
use super::*;

// A class, interface, enum or record header with its supertype clauses.
// Names are written as in source, without type arguments or annotations.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ClassHeader {
    pub kind: String,
    pub name: String,
    pub extends: Vec<String>,
    pub implements: Vec<String>,
    pub permits: Vec<String>,
}

// `import static X.member;`, or `import static X.*;` when `member` is None.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StaticImport {
    pub class: String,
    pub member: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct JavaHeader {
    pub classes: Vec<ClassHeader>,
    pub static_imports: Vec<StaticImport>,
}

fn ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

// The index after the bracket that closes the one at `i`.
fn close(m: &[u8], i: usize, open: u8, shut: u8) -> usize {
    let mut depth = 0usize;
    for (j, &b) in m.iter().enumerate().skip(i) {
        if b == open {
            depth += 1;
        } else if b == shut {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return j + 1;
            }
        }
    }
    m.len()
}

fn skip_space(m: &[u8], mut i: usize) -> usize {
    while i < m.len() && m[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

// The type names of one clause: `A<B>, @Ann p.C` gives `A` and `p.C`.
fn type_list(text: &str) -> Vec<String> {
    let plain = full_calls::strip_generics(text);
    let plain = re!(r"@[\w.$]+\s*(?:\([^)]*\))?").replace_all(&plain, " ");
    plain
        .split(',')
        .filter_map(|item| {
            let item = re!(r"\s*\.\s*").replace_all(item.trim(), ".");
            let name = re!(r"^[\p{L}_$][\w.$]*").find(&item)?.as_str().to_owned();
            Some(name)
        })
        .collect()
}

// Java source with comments and literals blanked, offsets and newlines
// kept, in one pass: `//` and `/* */` comments, text blocks (`"""` to an
// unescaped `"""`, across lines), strings and char literals with escapes.
// Whichever starts first wins, so a `"""` inside a comment or a string
// opens nothing.
fn java_masked(source: &str) -> String {
    let src = source.as_bytes();
    let mut out = src.to_vec();
    let n = src.len();
    let mut blank = |from: usize, to: usize| {
        for b in &mut out[from..to.min(n)] {
            if *b != b'\n' && *b != b'\r' {
                *b = b' ';
            }
        }
    };
    let mut i = 0;
    while i < n {
        let rest = &src[i..];
        let end = if rest.starts_with(b"//") {
            rest.iter().position(|&b| b == b'\n').map_or(n, |p| i + p)
        } else if rest.starts_with(b"/*") {
            src[i + 2..]
                .windows(2)
                .position(|w| w == b"*/")
                .map_or(n, |p| i + 2 + p + 2)
        } else if rest.starts_with(b"\"\"\"") {
            let mut j = i + 3;
            loop {
                if j + 3 > n {
                    break n;
                }
                if src[j] == b'\\' {
                    j += 2;
                } else if &src[j..j + 3] == b"\"\"\"" {
                    break j + 3;
                } else {
                    j += 1;
                }
            }
        } else if rest[0] == b'"' || rest[0] == b'\'' {
            let quote = rest[0];
            let mut j = i + 1;
            while j < n && src[j] != quote && src[j] != b'\n' {
                j += if src[j] == b'\\' { 2 } else { 1 };
            }
            (j + 1).min(n)
        } else {
            i += 1;
            continue;
        };
        blank(i, end);
        i = end.max(i + 1);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A Java type's declaration header as written. The stored signature
/// collapses line breaks, so a `//` comment inside the header would swallow
/// every clause after it. The header is the source span from the symbol's
/// start holding as many non-whitespace characters as the signature; when
/// the source does not yield that span, the signature is the fallback.
pub(super) fn java_header_source<'a>(content: &'a [u8], symbol: &'a Symbol) -> &'a str {
    let want = symbol
        .signature
        .chars()
        .filter(|c| !c.is_whitespace())
        .count();
    let Some(text) = content
        .get(symbol.source_start_byte..symbol.source_end_byte)
        .and_then(|b| std::str::from_utf8(b).ok())
    else {
        return &symbol.signature;
    };
    let mut seen = 0;
    for (j, c) in text.char_indices() {
        if seen == want {
            return &text[..j];
        }
        if !c.is_whitespace() {
            seen += 1;
        }
    }
    if seen == want {
        text
    } else {
        &symbol.signature
    }
}

pub(super) fn java_class_header(source: &str) -> JavaHeader {
    let masked = java_masked(source);
    let m = masked.as_bytes();
    let mut header = JavaHeader::default();
    for c in re!(r"\bimport\s+static\s+([^;]+);").captures_iter(&masked) {
        let spec: String = c[1].chars().filter(|ch| !ch.is_whitespace()).collect();
        let Some((class, member)) = spec.rsplit_once('.') else {
            continue;
        };
        if !re!(r"^[\p{L}_$][\w$]*(?:\.[\p{L}_$][\w$]*)*$").is_match(class) {
            continue;
        }
        header.static_imports.push(StaticImport {
            class: class.to_owned(),
            member: (member != "*").then(|| member.to_owned()),
        });
    }
    // Each header scan runs forward from its keyword; a keyword inside a
    // span an earlier scan already read is skipped, so an unclosed `<` or
    // clause costs one pass over the file in total, not one per match.
    let mut scanned = 0;
    for c in re!(r"\b(class|interface|enum|record)\s+([\p{L}_$][\w$]*)").captures_iter(&masked) {
        let (Some(keyword), Some(full)) = (c.get(1), c.get(0)) else {
            continue;
        };
        if keyword.start() < scanned {
            continue;
        }
        // `Foo.class` is an expression, not a declaration.
        let before = masked[..keyword.start()].trim_end();
        if before.ends_with('.') {
            continue;
        }
        let mut class = ClassHeader {
            kind: if before.ends_with('@') {
                "@interface"
            } else {
                &c[1]
            }
            .to_owned(),
            name: c[2].to_owned(),
            ..Default::default()
        };
        let mut i = skip_space(m, full.end());
        if m.get(i) == Some(&b'<') {
            i = skip_space(m, close(m, i, b'<', b'>'));
        }
        if class.kind == "record" && m.get(i) == Some(&b'(') {
            i = skip_space(m, close(m, i, b'(', b')'));
        }
        loop {
            i = skip_space(m, i);
            let start = i;
            while i < m.len() && ident(m[i]) {
                i += 1;
            }
            let clause = match &masked[start..i] {
                "extends" => &mut class.extends,
                "implements" => &mut class.implements,
                "permits" => &mut class.permits,
                _ => break,
            };
            // The clause runs to the next clause keyword or the body, outside
            // type arguments and annotation arguments.
            let list_start = i;
            let (mut angle, mut paren) = (0usize, 0usize);
            while i < m.len() {
                match m[i] {
                    b'<' => angle += 1,
                    b'>' => angle = angle.saturating_sub(1),
                    b'(' => paren += 1,
                    b')' => paren = paren.saturating_sub(1),
                    b'{' | b';' if angle == 0 && paren == 0 => break,
                    b if angle == 0 && paren == 0 && ident(b) && !ident(m[i - 1]) => {
                        let mut end = i;
                        while end < m.len() && ident(m[end]) {
                            end += 1;
                        }
                        if matches!(&masked[i..end], "extends" | "implements" | "permits") {
                            break;
                        }
                        i = end;
                        continue;
                    }
                    _ => {}
                }
                i += 1;
            }
            clause.extend(type_list(&masked[list_start..i]));
        }
        scanned = i;
        header.classes.push(class);
    }
    header
}
