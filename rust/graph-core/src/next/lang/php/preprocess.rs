use super::*;

// The pinned PHP grammar allows no constant in an enum body: the enum ends
// in an error at `const` and every member after it is lost. Parse a
// constant, typed or not, as a bare case instead. Extraction sees the
// original keyword and publishes each element as the class constant it is.
// A form other than `NAME = value` elements keeps its parse error.
pub(in super::super) fn php(src: &[u8]) -> Vec<u8> {
    pattern!(
        ENUM,
        r"(?i)\benum\s+[A-Za-z_\x80-\xff][\w\x80-\xff]*[^{;]*\{"
    );
    pattern!(
        CONST,
        r"(?i)^((?:(?:final|public|protected|private)\s+)*const)(?:\s+(\(?\s*\??\\?[A-Za-z_\x80-\xff][\w\x80-\xff\\]*(?:\s*\)?\s*[|&]\s*\(?\s*\\?[A-Za-z_\x80-\xff][\w\x80-\xff\\]*)*\s*\)?))?\s+[A-Za-z_\x80-\xff][\w\x80-\xff]*\s*="
    );
    // A string or comment may hold enum-like text, a quote or a semicolon.
    let comments = php_blank_comments(src, false);
    let code = php_blank_code(src, false);
    let mut out = src.to_vec();
    // Each byte is scanned once: a match inside an enum already scanned is
    // skipped, and an enum that never closes ends the search.
    let mut scanned = 0;
    for m in ENUM.find_iter(&code) {
        if m.start() < scanned
            || (m.start() > 0 && matches!(code[m.start() - 1], b'$' | b'>' | b':'))
        {
            continue;
        }
        let (mut depth, mut nested, mut stmt) = (1usize, 0usize, m.end());
        scanned = code.len();
        for i in m.end()..code.len() {
            match code[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    match depth {
                        0 => {
                            scanned = i + 1;
                            break;
                        }
                        1 => (stmt, nested) = (i + 1, 0),
                        _ => {}
                    }
                }
                b'(' | b'[' => nested += 1,
                b')' | b']' => nested = nested.saturating_sub(1),
                b';' if depth == 1 => {
                    php_enum_const(&code[..i], &comments, stmt, nested, &CONST, &mut out);
                    stmt = i + 1;
                    nested = 0;
                }
                _ => {}
            }
        }
    }
    out
}

// A copy of PHP source with its comments blanked, line breaks kept, and
// its strings kept. `in_php` says whether the text starts inside PHP code
// rather than inline HTML.
pub(in super::super) fn php_blank_comments(text: &[u8], in_php: bool) -> Vec<u8> {
    php_blank(text, false, in_php)
}

// A copy of PHP source with comments, string literals and inline HTML
// blanked, line breaks kept. Strings, heredocs and nowdocs can span lines.
pub(in super::super) fn php_blank_code(text: &[u8], in_php: bool) -> Vec<u8> {
    php_blank(text, true, in_php)
}

pub(super) fn php_blank(text: &[u8], code: bool, mut in_php: bool) -> Vec<u8> {
    let find = |text: &[u8], from: usize, needle: &[u8]| {
        text[from..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|p| from + p)
    };
    let mut out = text.to_vec();
    let mut i = 0;
    while i < out.len() {
        if !in_php {
            // Inline HTML runs to the next open tag; its quotes open nothing.
            let open = find(&out, i, b"<?").unwrap_or(out.len());
            if code {
                blank(&mut out[i..open]);
            }
            i = open + 2;
            in_php = true;
            continue;
        }
        let (end, literal) = match out[i] {
            b'?' if out.get(i + 1) == Some(&b'>') => {
                i += 2;
                in_php = false;
                continue;
            }
            b'\'' | b'"' | b'`' => (php_quoted_end(&out, i), true),
            b'<' if out[i..].starts_with(b"<<<") => match php_heredoc_end(&out, i) {
                Some(end) => (end, true),
                None => {
                    i += 3;
                    continue;
                }
            },
            b'/' if out.get(i + 1) == Some(&b'*') => {
                (find(&out, i + 2, b"*/").map_or(out.len(), |p| p + 2), false)
            }
            // A line comment ends at the line break or at a close tag.
            b'/' | b'#'
                if out[i] == b'#' && out.get(i + 1) != Some(&b'[')
                    || out[i] == b'/' && out.get(i + 1) == Some(&b'/') =>
            {
                let line = find(&out, i, b"\n").unwrap_or(out.len());
                let close = find(&out[..line], i, b"?>").unwrap_or(line);
                (close, false)
            }
            _ => {
                i += 1;
                continue;
            }
        };
        if code || !literal {
            blank(&mut out[i..end]);
        }
        i = end;
    }
    out
}

// The end of the quoted string starting at `start`. A double-quoted or
// backtick string can interpolate `{$...}` or `${...}`, whose code holds
// braces and strings of its own. An explicit stack keeps deep nesting off
// the call stack, and each byte is read once.
pub(super) fn php_quoted_end(text: &[u8], start: usize) -> usize {
    // Each entry: the quote, and the brace depth of an open interpolation.
    let mut stack = vec![(text[start], 0usize)];
    let mut j = start + 1;
    while j < text.len() {
        let Some((quote, depth)) = stack.last_mut() else {
            break;
        };
        let c = text[j];
        if *depth == 0 {
            if c == b'\\' {
                j += 2;
                continue;
            }
            if c == *quote {
                stack.pop();
                j += 1;
                if stack.is_empty() {
                    return j;
                }
                continue;
            }
            let next = text.get(j + 1).copied();
            if *quote != b'\'' && matches!((c, next), (b'{', Some(b'$')) | (b'$', Some(b'{'))) {
                *depth = 1;
                j += 2;
                continue;
            }
        } else {
            match c {
                b'{' => *depth += 1,
                b'}' => *depth -= 1,
                b'\'' | b'"' | b'`' => stack.push((c, 0)),
                _ => {}
            }
        }
        j += 1;
    }
    text.len()
}

// The end of a heredoc or nowdoc starting at `<<<`: past its closing
// identifier, which begins a line after optional indentation. One never
// closed runs to the end, like an unterminated string, so no text is
// scanned twice.
pub(super) fn php_heredoc_end(text: &[u8], at: usize) -> Option<usize> {
    let ident = |c: u8| c == b'_' || c.is_ascii_alphanumeric() || c >= 0x80;
    let mut i = at + 3;
    while matches!(text.get(i), Some(b' ' | b'\t')) {
        i += 1
    }
    let quoted = matches!(text.get(i), Some(b'\'' | b'"'));
    i += quoted as usize;
    let start = i;
    while text.get(i).copied().is_some_and(ident) {
        i += 1
    }
    let label = &text[start..i];
    if label.is_empty() || label[0].is_ascii_digit() {
        return None;
    }
    i += quoted as usize;
    let Some(first) = text
        .get(i..)
        .and_then(|rest| rest.iter().position(|&c| c == b'\n'))
    else {
        return Some(text.len());
    };
    let mut line = i + first + 1;
    loop {
        let mut j = line;
        while matches!(text.get(j), Some(b' ' | b'\t')) {
            j += 1
        }
        if text[j..].starts_with(label) && !text.get(j + label.len()).copied().is_some_and(ident) {
            return Some(j + label.len());
        }
        let Some(next) = text[line..].iter().position(|&c| c == b'\n') else {
            return Some(text.len());
        };
        line += next + 1;
    }
}

// Rewrite the enum member from `at` to the end of `code` when it is a
// constant whose elements, split at commas outside brackets, each start
// with `NAME =`.
pub(super) fn php_enum_const(
    code: &[u8],
    comments: &[u8],
    mut at: usize,
    nested: usize,
    re: &Regex,
    out: &mut [u8],
) {
    while at < code.len() && code[at].is_ascii_whitespace() {
        at += 1
    }
    // Skip attribute groups; the grammar accepts them on a case.
    while code[at..].starts_with(b"#[") {
        let mut depth = 0usize;
        let Some(close) = code[at + 1..].iter().position(|&c| {
            depth = match c {
                b'[' => depth + 1,
                b']' => depth - 1,
                _ => depth,
            };
            depth == 0
        }) else {
            return;
        };
        at += close + 2;
        while at < code.len() && code[at].is_ascii_whitespace() {
            at += 1
        }
    }
    let Some(cap) = re.captures(&code[at..]) else {
        return;
    };
    pattern!(ELEMENT, r"^\s*[A-Za-z_\x80-\xff][\w\x80-\xff]*\s*=");
    let Some(full) = cap.get(0) else {
        return;
    };
    let value = at + full.end();
    // Never rewrite across a close tag into inline HTML. Search the view
    // with strings blanked: `?>` inside a string closes nothing.
    if code[at..].windows(2).any(|w| w == b"?>") {
        return;
    }
    // Each element is `NAME = value` with a value: the strings are blank in
    // `code`, so read the value from the text with only comments blanked.
    let (mut depth, mut from) = (0usize, value);
    for i in value..=code.len() {
        let c = code.get(i).copied().unwrap_or(b',');
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if comments[from..i].trim_ascii().is_empty() {
                    return;
                }
                if i == code.len() {
                    break;
                }
                let Some(next) = ELEMENT.find(&code[i + 1..]) else {
                    return;
                };
                from = i + 1 + next.end();
            }
            _ => {}
        }
    }
    if nested == 0 {
        // A case value must be a string or integer literal, so blank the
        // values and later elements: the member parses as a bare case up
        // to its semicolon.
        // Keep line breaks inside the modifiers, so later lines keep theirs.
        // A declared type (PHP 8.3) goes too: a case has none, and the
        // published constant, like a class constant's, starts at its name.
        let Some(header) = cap.get(2).or(cap.get(1)) else {
            return;
        };
        let head = header.end();
        let keyword = &mut out[at..at + head];
        blank(keyword);
        keyword[..4].copy_from_slice(b"case");
        blank(&mut out[value - 1..code.len()]);
    }
}

#[cfg(test)]
mod identifier_tests {
    // A Ruby heredoc body and an OCaml quoted string end at a word, so their
    // bodies keep their bytes; code outside them is still masked.
    #[test]
    fn literal_bodies_are_never_masked() {
        let ruby = "a = <<Xx\n\u{c9}\nXx\nb = <<~XX\n  \u{c9}\n  XX\nclass \u{c9}cran; end\n";
        let mut masked = ruby.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Constants);
        let masked = String::from_utf8(masked).unwrap();
        assert!(
            masked.starts_with("a = <<Xx\n\u{c9}\nXx\nb = <<~XX\n  \u{c9}\n  XX\n"),
            "{masked}"
        );
        assert!(masked.ends_with("class Xxcran; end\n"), "{masked}");
        // A shift is no opener, and an opener that never closes protects
        // nothing, so the constant after them is still masked.
        let shifted = "x = (1)<<Shift\ny = <<Never\nclass \u{c9}cran; end\n";
        let mut masked = shifted.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Constants);
        assert!(String::from_utf8(masked)
            .unwrap()
            .ends_with("class Xxcran; end\n"));
        let ocaml = "let s = {xx|\u{e9}|xx}\nlet caf\u{e9} = 1\n";
        let mut masked = ocaml.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Ascii);
        assert_eq!(
            String::from_utf8(masked).unwrap(),
            "let s = {xx|\u{e9}|xx}\nlet cafxx = 1\n"
        );
    }

    // Dollar-quoted SQL strings keep their bytes, tags included, so one
    // string's tag cannot be masked into another's; names around them are.
    #[test]
    fn sql_dollar_quotes_are_never_masked() {
        let sql = "SELECT $\u{e9}$before $\u{436}$ after$\u{e9}$, \u{436}\u{436} FROM t;\n";
        let mut masked = sql.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Sql);
        assert_eq!(
            String::from_utf8(masked).unwrap(),
            "SELECT $\u{e9}$before $\u{436}$ after$\u{e9}$, \u{e9}\u{e9} FROM t;\n"
        );
        // A tag inside a string opens nothing; parameters are no tags.
        let sql = "SELECT '$unused$', $\u{e9}$before $\u{436}$ \" after$\u{e9}$;\nINSERT INTO t VALUES ($1,$2);\nCREATE TABLE \u{436}\u{436} (id INT);\nINSERT INTO t VALUES ($1,$2);\n";
        let mut masked = sql.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Sql);
        let masked = String::from_utf8(masked).unwrap();
        assert!(
            masked.contains("$\u{e9}$before $\u{436}$ \" after$\u{e9}$"),
            "{masked}"
        );
        assert!(
            masked.contains("CREATE TABLE \u{e9}\u{e9} (id INT)"),
            "{masked}"
        );
        // An unmatched opener does not stop later quotes being found.
        let sql = "SELECT $a$ x; SELECT $b$\u{436}$b$, \u{436};\n";
        let mut masked = sql.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Sql);
        assert_eq!(
            String::from_utf8(masked).unwrap(),
            "SELECT $a$ x; SELECT $b$\u{436}$b$, \u{e9};\n"
        );
    }

    // Layout-sensitive grammars read columns in characters: with `columns`,
    // every line keeps its byte length and its character count.
    #[test]
    fn column_mask_keeps_bytes_and_character_columns() {
        let src = "run = (\"\u{e9}\", do putStrLn \"a\"\n               putStrLn \"b\")\n\u{5408}\u{8ba1} \u{c9}cran \u{1d41a}x = 1\n";
        let mut masked = src.as_bytes().to_vec();
        super::identifiers(&mut masked, super::Names::Columns);
        let masked = String::from_utf8(masked).expect("the mask writes whole characters");
        assert_ne!(masked, src);
        for (before, after) in src.lines().zip(masked.lines()) {
            assert_eq!(before.len(), after.len(), "{after}");
            assert_eq!(before.chars().count(), after.chars().count(), "{after}");
        }
        assert!(masked.contains("\u{c9}cran"), "{masked}");
        assert!(
            !masked.contains('\u{5408}') && !masked.contains('\u{1d41a}'),
            "{masked}"
        );
    }
}
