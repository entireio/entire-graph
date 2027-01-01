use super::*;
use crate::syntax::go_dispatch::literals::unquote;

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
