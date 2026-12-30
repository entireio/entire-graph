//! Full C directive-only files. Consume the device's directive spans and
//! tags. Function-like macros, expressions and conditional alternatives need
//! the original preprocessor and grammar walk.
use super::Token;
use crate::model::{hash, normalize, Entity, File};

fn ident(s: &str) -> bool {
    s.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(super) fn parse(file: &File, tokens: &[Token]) -> Option<Vec<Entity>> {
    let src = std::str::from_utf8(&file.content).ok()?;
    // Supplementation in the ordinary grammar can see directive-shaped
    // text in a comment. Leave such inputs to the canonical implementation.
    if tokens.iter().any(|t| {
        matches!(t.kind, 5 | 6)
            && (t.text(src).contains('#')
                || (file.language == "C++" && t.text(src).contains("using")))
    }) {
        return None;
    }
    if !tokens.iter().any(|t| t.tag == 5) {
        return super::c::parse(file, tokens, true);
    }
    if file.language != "C"
        || !src.ends_with('\n')
        || src.contains(['\0', '\r', '\\', '@', ':', '&', '\u{b}', '\u{c}'])
    {
        return None;
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut guard = None;
    let mut closed = false;
    let mut prior = 0;
    let mut line = 1;
    for &t in tokens {
        if matches!(t.kind, 5 | 6) {
            continue;
        }
        if t.kind != 7 || closed {
            return None;
        }
        let start = t.start as usize;
        let before = &src[prior..start];
        if !before
            .rsplit('\n')
            .next()?
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t'))
        {
            return None;
        }
        line += before.bytes().filter(|&b| b == b'\n').count();
        prior = t.end as usize;
        let raw = t.text(src).trim_end_matches([' ', '\t']);
        if !raw.is_ascii() {
            return None;
        }
        if let Some(name) = raw.strip_prefix("#ifndef ") {
            if guard.is_some() || !out.is_empty() || !ident(name) {
                return None;
            }
            guard = Some(name);
            continue;
        }
        if raw == "#endif" && guard.is_some() && !out.is_empty() {
            closed = true;
            continue;
        }
        if t.tag != 5 {
            return None;
        }
        let mut fields = raw
            .strip_prefix("#define")?
            .strip_prefix([' ', '\t'])?
            .split_ascii_whitespace();
        let name = fields.next()?;
        if !ident(name) || (out.is_empty() && guard.is_some_and(|g| g != name)) {
            return None;
        }
        if let Some(value) = fields.next() {
            if fields.next().is_some()
                || !(ident(value)
                    || value.bytes().all(|b| b.is_ascii_digit())
                    || value
                        .strip_prefix("0x")
                        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())))
            {
                return None;
            }
        }
        if !seen.insert(name) {
            return None;
        }
        let mut e = Entity {
            kind: "macro".into(),
            name: name.into(),
            signature: raw.into(),
            start_line: line,
            end_line: line,
            body_hash: hash(&normalize(raw)),
            ..Default::default()
        };
        e.fingerprint = crate::syntax::fingerprint(&e, raw);
        out.push(e);
    }
    (guard.is_none() || closed).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn header_directive_contract() {
        if !crate::next::gpu::available() {
            return;
        }
        for (ok, src) in [
            (true, "/* public */\n#ifndef HEADER_H\n#define HEADER_H\n#define FIRST 0x1b\n#define SECOND FIRST\n#endif\n"),
            (true, "#define FIRST 23\n// intervening comment\n#define FLAG\n"),
            (false, "/*\n#define FOO 42\n*/\n"),
            (false, "#ifndef MISSING\n#define MISSING\n"),
            (false, "#define VALUE 1"),
            (false, "#define 3BAD 4\n"),
            (false, "#define F(x) x\n"),
            (false, "#define DUP 1\n#define DUP 2\n"),
            (false, "#if 0\n#define HIDDEN 4\n#endif\n"),
        ]{
            let mut f=File{path:"plain.h".into(),language:"C".into(),content:src.as_bytes().to_vec(),..Default::default()};
            let tokens=super::super::test_tokens(&f).unwrap();
            let got=parse(&f,&tokens);
            assert_eq!(got.is_some(),ok,"{src}");
            if let Some(got)=got{
                let cpu=crate::syntax::c_family::declarations(&mut f,true);
                assert!(cpu.failures.is_empty(),"{src}");
                assert_eq!(serde_json::to_value(got).unwrap(),serde_json::to_value(cpu.entities).unwrap(),"{src}");
            }
        }
    }
}
