//! The code of a file in which only real calls with a receiver can be read.
//! The syntax tree decides: comments and the text of strings, regular
//! expressions and heredocs are blanked (the code of an interpolation stays),
//! and every member operator (`.`, `::`, `->`) that is not the operator of a
//! call with a receiver is blanked, so `Widget.tally(` survives only where
//! the tree has that call. A top-level statement that holds a syntax error is
//! blanked whole. Offsets and line breaks are unchanged.
use super::*;

/// The languages whose top-level receiver calls are read this way.
pub(crate) fn supported(language: &str) -> bool {
    matches!(
        language,
        "Ruby" | "Python" | "Swift" | "Kotlin" | "Scala" | "Julia" | "PHP" | "Groovy"
    )
}

pub(crate) fn read(path: &str, language: &str, src: &[u8]) -> Option<Vec<u8>> {
    if !supported(language) {
        return None;
    }
    if language == "Groovy" {
        return Some(groovy(src));
    }
    let (lang, grammar) = grammar_for(language, path, false, false)?;
    let masked: std::borrow::Cow<[u8]> = match lang {
        Language::Kotlin => mask::kotlin(src, path.ends_with(".kts")).into(),
        Language::Swift => mask::swift(src).into(),
        Language::Php => mask::php(src).into(),
        _ => module_sites::masked(lang, src),
    };
    if masked.len() != src.len() {
        return None;
    }
    let mut parser = Parser::new(grammar);
    let tree = parser.parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    // The output starts from the bytes the tree was read from: a language
    // mask can blank a construct the grammar cannot read (Swift multi-line
    // strings), and the tree's literal then covers only what is left.
    let src: &[u8] = &masked;
    let mut out = src.to_vec();
    let mut keep = vec![false; src.len()];
    visit(root, lang, src, &mut out, &mut keep);
    for (i, b) in out.iter_mut().enumerate() {
        if !matches!(*b, b'.' | b':' | b'-' | b'>' | b'?' | b'&') || !operator_byte(src, i) {
            continue;
        }
        // A safe-navigation mark (`&.`, `?.`, `?->`) reads as the plain
        // operator; any operator outside a call with a receiver is blanked.
        if !keep[i] || matches!(*b, b'?' | b'&') {
            *b = b' ';
        }
    }
    // Code in a statement the parser could not read is not guessed at.
    for n in root.children() {
        if n.has_error() || n.ty() == b"ERROR" {
            blank(&mut out, n.start(), n.end());
        }
    }
    Some(out)
}

// Groovy has no grammar here, so its own lexer decides: comments, strings,
// slashy and dollar-slashy strings and `~/regex/` are blanked, while the code
// of an interpolation (`${...}` in a double-quoted, triple-double-quoted,
// slashy or dollar-slashy string) stays and is lexed the same way. A
// safe-navigation or spread mark (`?.`, `*.`) reads as the plain operator.
fn groovy(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    groovy_code(src, 0, &mut out, false, 0, true);
    out
}

/// Groovy source with comments and every string literal blanked, offsets
/// and line breaks unchanged: the one Groovy lexer, shared with the
/// declaration scan in `syntax/groovy.rs`.
pub(crate) fn groovy_masked(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    groovy_code(src, 0, &mut out, false, 0, false);
    out
}

// Words after which `/` begins a slashy string, not a division.
fn groovy_keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"return"
            | b"in"
            | b"case"
            | b"assert"
            | b"throw"
            | b"else"
            | b"yield"
            | b"def"
            | b"new"
            | b"and"
            | b"or"
            | b"not"
            | b"instanceof"
    )
}

// Interpolations nested deeper than this are blanked rather than lexed.
const GROOVY_NESTING: usize = 32;

// Whether a `/` at `i` opens a slashy string. The declaration scan
// (`keep` false) keeps the opener rule it has always had: only after `=`,
// `(`, `,` or `[` in the code so far. Top-level calls read the token
// context: after anything but an operand.
fn slashy(keep: bool, operand: bool, rest: &[u8], out: &[u8], i: usize) -> bool {
    if !keep {
        return trim(&out[..i])
            .last()
            .is_some_and(|b| matches!(*b, b'=' | b'(' | b',' | b'['));
    }
    !operand && !rest.starts_with(b"/=")
}

// Lexes code from `i`; inside an interpolation it stops after the brace
// that closes it and returns the position after it. With `keep` false every
// string is blanked whole (interpolations included) and operators are left
// as written, for the Groovy declaration scan.

fn groovy_code(
    src: &[u8],
    mut i: usize,
    out: &mut [u8],
    interpolation: bool,
    level: usize,
    keep: bool,
) -> usize {
    // Whether the previous token is an operand, after which `/` divides.
    let mut operand = false;
    let mut depth = 0usize;
    while i < src.len() {
        let rest = &src[i..];
        let start = i;
        let c = src[i];
        if rest.starts_with(b"//") || (rest.starts_with(b"#!") && i == 0) {
            while i < src.len() && src[i] != b'\n' {
                i += 1;
            }
            blank(out, start, i);
            continue;
        }
        if rest.starts_with(b"/*") {
            i = find(src, i + 2, b"*/").map_or(src.len(), |e| e + 2);
            blank(out, start, i);
            continue;
        }
        let literal: Option<(&[u8], &[u8], bool)> = if rest.starts_with(b"$/") {
            Some((b"$/", b"/$", true))
        } else if rest.starts_with(b"'''") {
            Some((b"'''", b"'''", false))
        } else if rest.starts_with(b"\"\"\"") {
            Some((b"\"\"\"", b"\"\"\"", true))
        } else if c == b'\'' {
            Some((b"'", b"'", false))
        } else if c == b'"' {
            Some((b"\"", b"\"", true))
        } else if c == b'/' && slashy(keep, operand, rest, out, i) {
            Some((b"/", b"/", true))
        } else {
            None
        };
        if let Some((open, close, gstring)) = literal {
            i = groovy_string(
                src,
                i + open.len(),
                close,
                gstring && keep,
                out,
                start,
                level,
            );
            operand = true;
            continue;
        }
        if interpolation {
            match c {
                b'{' => depth += 1,
                b'}' if depth == 0 => {
                    blank(out, i, i + 1);
                    return i + 1;
                }
                b'}' => depth -= 1,
                _ => {}
            }
        }
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
            let word = i;
            while i < src.len()
                && (src[i].is_ascii_alphanumeric() || src[i] == b'_' || src[i] == b'$')
            {
                i += 1;
            }
            operand = !groovy_keyword(&src[word..i]);
            continue;
        }
        // A postfix `++` or `--` leaves an operand, as in `i++ / 2`.
        if operand && matches!(c, b'+' | b'-') && src.get(i + 1) == Some(&c) {
            i += 2;
            continue;
        }
        if keep && matches!(c, b'?' | b'*') && src.get(i + 1) == Some(&b'.') {
            out[i] = b' ';
        }
        if !c.is_ascii_whitespace() {
            // A closing brace ends an operand too, as in
            // `xs.sum { it } / xs.size()`.
            operand = matches!(c, b')' | b']' | b'}');
        }
        i += 1;
    }
    i
}

// Blanks a string from `start` (its opening delimiter) to its closing
// delimiter, keeping the code of its interpolations; returns the position
// after it.
fn groovy_string(
    src: &[u8],
    mut i: usize,
    close: &[u8],
    gstring: bool,
    out: &mut [u8],
    start: usize,
    level: usize,
) -> usize {
    let gstring = gstring && level < GROOVY_NESTING;
    blank(out, start, i);
    while i < src.len() && !src[i..].starts_with(close) {
        if src[i] == b'\\' && close != b"/$" {
            blank(out, i, (i + 2).min(src.len()));
            i += 2;
            continue;
        }
        if gstring && src[i..].starts_with(b"${") {
            blank(out, i, i + 2);
            i = groovy_code(src, i + 2, out, true, level + 1, true);
            continue;
        }
        blank(out, i, i + 1);
        i += 1;
    }
    let end = (i + close.len()).min(src.len());
    blank(out, i.min(src.len()), end);
    end
}

fn find(src: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    src.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

// A byte of a member operator in code: `.`, `&.`, `?.`, `::`, `->`, `?->`.
fn operator_byte(src: &[u8], i: usize) -> bool {
    let at = |j: usize| src.get(j).copied().unwrap_or(0);
    match at(i) {
        b'.' => !(at(i + 1).is_ascii_digit() && i > 0 && at(i - 1).is_ascii_digit()),
        b':' => at(i + 1) == b':' || (i > 0 && at(i - 1) == b':'),
        b'-' => at(i + 1) == b'>',
        b'>' => i > 0 && at(i - 1) == b'-',
        b'?' => matches!(at(i + 1), b'.' | b'-'),
        b'&' => at(i + 1) == b'.',
        _ => false,
    }
}

fn blank(out: &mut [u8], start: usize, end: usize) {
    let len = out.len();
    for b in &mut out[start.min(len)..end.min(len)] {
        if *b != b'\n' && *b != b'\r' {
            *b = b' ';
        }
    }
}

fn comment(ty: &[u8]) -> bool {
    ty.windows(7).any(|w| w == b"comment")
}

// String-like literals whose text is not code.
fn literal(ty: &[u8]) -> bool {
    let has = |s: &[u8]| ty.windows(s.len()).any(|w| w == s);
    (has(b"string") || has(b"regex") || has(b"heredoc") || has(b"nowdoc")) && !interpolation(ty)
}

// The code inside a string: `#{...}`, `${...}`, `\(...)`, `{...}`, `$(...)`.
fn interpolation(ty: &[u8]) -> bool {
    matches!(
        ty,
        b"interpolation"
            | b"interpolated_expression"
            | b"interpolated_identifier"
            | b"interpolation_expression"
            | b"string_interpolation"
    )
}

// The callee of a call with a receiver, whose operators are kept.
fn receiver_callee(n: Node, lang: Language) -> Option<Node> {
    let ty = n.ty();
    match lang {
        Language::Ruby if ty == b"call" && n.field(b"receiver").is_some() => Some(n),
        Language::Php
            if matches!(
                ty,
                b"member_call_expression"
                    | b"nullsafe_member_call_expression"
                    | b"scoped_call_expression"
            ) =>
        {
            Some(n)
        }
        Language::Python if ty == b"call" => {
            n.field(b"function").filter(|f| f.ty() == b"attribute")
        }
        Language::Swift | Language::Kotlin if ty == b"call_expression" => n
            .children()
            .into_iter()
            .next()
            .filter(|f| f.ty() == b"navigation_expression"),
        Language::Scala | Language::Julia if ty == b"call_expression" => n
            .field(b"function")
            .or_else(|| n.children().into_iter().next())
            .filter(|f| f.ty() == b"field_expression"),
        _ => None,
    }
}

// The walk is iterative: deeply nested sources must not exhaust the stack.
// A node is read as code, or (inside a literal) searched for the code of
// its interpolations.
fn visit(root: Node, lang: Language, src: &[u8], out: &mut [u8], keep: &mut [bool]) {
    let mut stack = vec![(root, 0usize, false)];
    while let Some((n, depth, in_literal)) = stack.pop() {
        if depth >= LIMIT as usize {
            continue;
        }
        if in_literal {
            for c in n.children() {
                let php_code = lang == Language::Php
                    && n.ty() == b"encapsed_string"
                    && !literal(c.ty())
                    && !matches!(
                        c.ty(),
                        b"escape_sequence" | b"string_content" | b"string_value"
                    );
                if php_code {
                    out[c.start()..c.end()].copy_from_slice(&src[c.start()..c.end()]);
                    stack.push((c, depth + 1, false));
                } else if interpolation(c.ty()) {
                    // Only the expressions: a delimiter such as `#{` would
                    // read as a comment to the resolver's own masking.
                    for e in c.children() {
                        out[e.start()..e.end()].copy_from_slice(&src[e.start()..e.end()]);
                        stack.push((e, depth + 2, false));
                    }
                } else {
                    stack.push((c, depth + 1, true));
                }
            }
            continue;
        }
        let ty = n.ty();
        if comment(ty) {
            blank(out, n.start(), n.end());
            continue;
        }
        if literal(ty) {
            blank(out, n.start(), n.end());
            stack.push((n, depth + 1, true));
            continue;
        }
        if lang == Language::Swift {
            if let Some((name, generics, dot_end)) = swift_generic_call(n) {
                blank(out, generics.0, generics.1);
                for b in &mut keep[name..dot_end] {
                    *b = true;
                }
            }
        }
        if let Some(callee) = receiver_callee(n, lang) {
            // Generic arguments of a type receiver, as in `Box<Int>.make()`,
            // are not part of the name the call is resolved by.
            if lang == Language::Swift {
                if let Some(args) = callee.find(&[b"type_arguments"]) {
                    blank(out, args.start(), args.end());
                }
            }
            // Only the receiver, the operator and the method name: arguments
            // are read on their own.
            let name = match lang {
                Language::Ruby => callee.field(b"method"),
                Language::Php => callee.field(b"name"),
                _ => None,
            };
            let end = name.map_or(callee.end(), |n| n.end()).min(keep.len());
            for b in &mut keep[callee.start()..end] {
                *b = true;
            }
        }
        stack.extend(n.children().into_iter().map(|c| (c, depth + 1, false)));
    }
}

// The Swift grammar reads `Box<Int>.make()` as `Box < (Int > .make())`.
// Exactly that shape, with no space around the angle brackets and the dot
// right after `>`, is a call on the generic type `Box`: returns the type
// name's start, the span of `<Int>` and the end of the `.`.
fn swift_generic_call(n: Node) -> Option<(usize, (usize, usize), usize)> {
    if n.ty() != b"comparison_expression" {
        return None;
    }
    let outer = n.all_children();
    let [name, lt, inner] = outer.as_slice() else {
        return None;
    };
    if name.ty() != b"simple_identifier"
        || lt.ty() != b"<"
        || inner.ty() != b"comparison_expression"
    {
        return None;
    }
    let parts = inner.all_children();
    let [arg, gt, call] = parts.as_slice() else {
        return None;
    };
    if !matches!(arg.ty(), b"simple_identifier" | b"user_type") || gt.ty() != b">" {
        return None;
    }
    let prefix = call
        .children()
        .into_iter()
        .next()
        .filter(|p| call.ty() == b"call_expression" && p.ty() == b"prefix_expression")?;
    let dot = prefix
        .all_children()
        .into_iter()
        .next()
        .filter(|d| d.ty() == b".")?;
    let tight = name.end() == lt.start() && gt.end() == dot.start();
    tight.then_some((name.start(), (lt.start(), gt.end()), dot.end()))
}

/// PHP namespace sections, each read with the namespace and `use` scope
/// in force there: a braced `namespace X { }` is its body, `namespace X;`
/// runs to the next namespace. A file without one is a single section.
pub(crate) fn php_sections(src: &[u8]) -> Vec<std::ops::Range<usize>> {
    let masked = mask::php(src);
    let mut parser = Parser::new(unsafe { tree_sitter_php() });
    let Some(tree) = parser.parse(&masked) else {
        return Vec::new();
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    let spaces: Vec<_> = root
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"namespace_definition")
        .collect();
    if spaces.is_empty() {
        return vec![0..src.len()];
    }
    let mut out = Vec::new();
    for (i, n) in spaces.iter().enumerate() {
        let end = match n.field(b"body") {
            Some(body) => body.end(),
            None => spaces.get(i + 1).map_or(src.len(), |next| next.start()),
        };
        out.push(n.start()..end);
    }
    out
}

#[cfg(test)]
mod tests {
    // Deeply nested sources must not exhaust a small thread stack (the
    // Windows default is 1 MiB), as a recursive walk did.
    #[test]
    fn deep_nesting_fits_a_small_stack() {
        let depth = 6000;
        let src = format!("x = {}1{}\nw.go()\n", "(".repeat(depth), ")".repeat(depth));
        let ruby = format!("x = {}1{}\nW.go\n", "[".repeat(depth), "]".repeat(depth));
        let groovy = format!(
            "println {}1{}\nW.go()\n",
            "\"${".repeat(depth),
            "}\"".repeat(depth)
        );
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                for (lang, path, text) in [
                    ("Python", "a.py", &src),
                    ("Ruby", "a.rb", &ruby),
                    ("Groovy", "a.groovy", &groovy),
                ] {
                    let out = super::read(path, lang, text.as_bytes());
                    assert!(out.is_some_and(|o| o.len() == text.len()), "{lang}");
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
