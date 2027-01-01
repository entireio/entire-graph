use super::*;

// The Kotlin mask blanks `class Box<T>(` type parameters the grammar cannot
// parse. Read them from the original source after the class name.
pub(super) fn kotlin_masked(n: Node, src: &[u8], names: &mut Vec<String>) {
    let Some(class) = n
        .children()
        .into_iter()
        .find(|c| c.ty() == b"type_identifier")
    else {
        return;
    };
    let rest = &src[class.end()..];
    let Some(list) = rest
        .trim_ascii_start()
        .strip_prefix(b"<")
        .and_then(|r| r.split(|&b| b == b'>').next())
        .filter(|l| !l.iter().any(|b| b"<(){}\n".contains(b)))
    else {
        return;
    };
    for part in list.split(|&b| b == b',') {
        let head = part.split(|&b| b == b':').next().unwrap_or_default();
        let word = head
            .split(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
            .rfind(|w| !w.is_empty());
        names.extend(
            word.and_then(|w| std::str::from_utf8(w).ok())
                .map(str::to_owned),
        );
    }
}
