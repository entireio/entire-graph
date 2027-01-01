// The length of the Go comment `rest` opens with: Some(None) when it opens
// with no comment, None when it opens an unclosed block comment.
pub(super) fn go_comment(rest: &[u8]) -> Option<Option<usize>> {
    if rest.starts_with(b"//") {
        Some(Some(
            rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len()),
        ))
    } else if rest.starts_with(b"/*") {
        Some(Some(rest.windows(2).position(|w| w == b"*/")? + 2))
    } else {
        Some(None)
    }
}

// The source after leading whitespace and comments; None inside an
// unclosed block comment.
pub(super) fn skip_go_comments(mut rest: &[u8]) -> Option<&[u8]> {
    loop {
        rest = rest.trim_ascii_start();
        match go_comment(rest)? {
            Some(len) => rest = &rest[len..],
            None => return Some(rest),
        }
    }
}

// Whether `rest`, which starts past whitespace and comments, is `"C"` itself
// (a comment inside an import group), or `import`, optional whitespace, an
// optional `(` and more whitespace or comments, then `"C"` (`import "C"`,
// `import"C"`, `import ("C")`, `import (\n/* ... */\n"C"\n)`).
pub(super) fn imports_c(rest: &[u8]) -> bool {
    if rest.starts_with(b"\"C\"") {
        return true;
    }
    let Some(after) = rest.strip_prefix(b"import") else {
        return false;
    };
    if after
        .first()
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return false;
    }
    let after = after.trim_ascii_start();
    let after = after.strip_prefix(b"(").unwrap_or(after);
    skip_go_comments(after).is_some_and(|r| r.starts_with(b"\"C\""))
}
