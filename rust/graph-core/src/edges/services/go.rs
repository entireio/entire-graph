use super::*;

fn unquote(token: &str) -> Option<String> {
    let body = &token[1..token.len() - 1];
    if token.starts_with(char::from(96)) {
        return Some(body.replace('\r', ""));
    }
    let mut chars = body.chars();
    let mut text = String::new();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            text.push(ch);
            continue;
        }
        let esc = chars.next()?;
        text.push(match esc {
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            '"' | '\\' => esc,
            'x' | 'u' | 'U' | '0'..='7' => {
                let (base, count, mut value) = match esc {
                    'x' => (16, 2, 0),
                    'u' => (16, 4, 0),
                    'U' => (16, 8, 0),
                    _ => (8, 2, esc.to_digit(8)?),
                };
                for _ in 0..count {
                    value = value * base + chars.next()?.to_digit(base)?;
                }
                if count == 2 && value > 255 {
                    return None;
                }
                char::from_u32(value)?
            }
            _ => return None,
        });
    }
    Some(text)
}

// Keep comments, runes and entire quoted strings opaque to selector matching.
pub(super) fn requests(s: &Symbol, block: &str, emit: &mut dyn FnMut(Relation)) {
    if !block.contains("NewRequest") && !block.contains("#graphql") {
        return;
    }
    let mut tokens=re!(r#"(?s)//[^\n]*|/\*.*?\*/|\x60[^\x60]*\x60|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|[\w]+|[^\s]"#)
        .find_iter(block).map(|m|m.as_str()).filter(|s|!s.starts_with("//")&&!s.starts_with("/*")).peekable();
    let mut prev = [""; 5];
    while let Some(tok) = tokens.next() {
        let next = tokens.peek().copied().unwrap_or("");
        if tok.len() >= 2
            && matches!(tok.as_bytes()[0], 34 | 96)
            && prev[4] != "+"
            && !matches!(next, "+" | "[")
        {
            let direct = prev[0] != "."
                && prev[1..] == ["graphql", ".", "NewRequest", "("]
                && matches!(next, ")" | ",");
            if let Some(text) = unquote(tok) {
                if direct || text.lines().next().is_some_and(|l| l.trim() == "#graphql") {
                    let doc = re!(r####"(?s)#[^\r\n]*|"""(?:\\"""|.)*?"""|"(?:\\.|[^"\\])*""####)
                        .replace_all(&text, " ");
                    operations(s, &doc, true, emit);
                }
            }
        }
        prev.rotate_left(1);
        prev[4] = tok;
    }
}
