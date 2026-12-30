//! Full C and C++ consumers for device-tagged directives and C prototypes.
//! No partial publication. Anything needing a function body, projected declaration
//! or grammar recovery goes through the normal parser with its diagnostics.
#[path = "header_aggregate.rs"]
mod aggregate;
use super::{c, Token};
use crate::model::{hash, normalize, Entity, File, Parsed};
use crate::syntax::call_sites::Exclusions;
use std::collections::HashSet;

fn ident(s: &str) -> bool {
    s.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// The lexer verifies balanced quotes and single-line comments. A comment
// may terminate a directive, but splitting a replacement list around an
// internal comment can change what the preprocessor grammar accepts.
fn contents(raw: &str) -> Option<&str> {
    let mut text = raw.trim_end();
    if let Some((head, rest)) = text.split_once("/*") {
        if rest.split_once("*/")?.1.trim().is_empty() && !head.contains(['"', '\'']) {
            text = head.trim_end();
        } else {
            return None;
        }
    }
    if let Some((head, _)) = text.split_once("//") {
        if head.contains(['"', '\'']) {
            return None;
        }
        text = head.trim_end();
    }
    Some(text)
}

// The tree treats replacement text as a preprocessor argument. Only an
// opening parenthesis adjacent to the name starts a parameter list.
fn macro_name(body: &str) -> Option<&str> {
    let n = body
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    let (name, tail) = body.split_at(n);
    if !ident(name) {
        return None;
    }
    if let Some(params) = tail.strip_prefix('(') {
        let (params, _) = params.split_once(')')?;
        if !params.trim().is_empty() && !params.split(',').all(|s| ident(s.trim())) {
            return None;
        }
    } else if !tail.is_empty() && !tail.starts_with([' ', '\t']) {
        return None;
    }
    Some(name)
}

// Accept only type spellings with no attributes, initializers, nested
// declarators or array bounds. A declarator name cannot be a C keyword.
fn ordinary_name(s: &str) -> bool {
    // c_family::mask blanks these annotation spellings even when they
    // occur as enum constants or identifiers. The resulting grammar may
    // report recovery diagnostics which require the actual syntax tree.
    if [
        "DLLIMPORT",
        "DLLEXPORT",
        "_EXTERN",
        "_NORETURN",
        "_STDCALL",
        "_INLINE",
    ]
    .iter()
    .any(|suffix| s.ends_with(suffix))
        || s.starts_with("pg_attribute_")
        || s.starts_with("BKI_")
        || matches!(
            s,
            "PG_USED_FOR_ASSERTS_ONLY"
                | "NON_EXEC_STATIC"
                | "WINAPI"
                | "APIENTRY"
                | "WINBASEAPI"
                | "CALLBACK"
                | "_CRTIMP"
                | "UNITTEST"
                | "WARN_UNUSED_RESULT"
                | "z_const"
        )
    {
        return false;
    }
    ident(s)
        && !s.starts_with("__")
        && !matches!(
            s,
            "auto"
                | "break"
                | "case"
                | "char"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "double"
                | "else"
                | "enum"
                | "extern"
                | "float"
                | "for"
                | "goto"
                | "if"
                | "inline"
                | "int"
                | "long"
                | "register"
                | "restrict"
                | "return"
                | "short"
                | "signed"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "typedef"
                | "union"
                | "unsigned"
                | "void"
                | "volatile"
                | "while"
                | "asm"
                | "typeof"
                | "alignas"
                | "alignof"
                | "constexpr"
                | "nullptr"
                | "static_assert"
                | "thread_local"
                | "_Alignas"
                | "_Alignof"
                | "_Atomic"
                | "_Generic"
                | "_Noreturn"
                | "_Static_assert"
                | "_Thread_local"
        )
}

fn ty(src: &str, mut parts: &[Token], named: bool) -> Option<()> {
    if parts.first()?.text(src) == "const" {
        parts = &parts[1..];
    }
    match parts.first()?.text(src) {
        "struct" | "enum" | "union" => {
            let tag = parts.get(1)?;
            if tag.tag != 2 || !ordinary_name(tag.text(src)) {
                return None;
            }
            parts = &parts[2..];
        }
        "unsigned" | "signed" => {
            parts = &parts[1..];
            if parts
                .first()
                .is_some_and(|t| matches!(t.text(src), "char" | "short" | "int" | "long"))
            {
                parts = &parts[1..];
            }
        }
        "void" | "int" | "char" | "short" | "long" | "float" | "double" => parts = &parts[1..],
        word if ordinary_name(word) => parts = &parts[1..],
        _ => return None,
    }
    for _ in 0..4 {
        if parts.first().is_some_and(|p| p.text(src) == "*") {
            parts = &parts[1..];
        } else {
            break;
        }
    }
    match parts {
        [] if !named => Some(()),
        [name] if ordinary_name(name.text(src)) => Some(()),
        _ => None,
    }
}

fn declaration(
    src: &str,
    tokens: &[Token],
    start: usize,
    end: usize,
    masks: &mut Vec<std::ops::Range<usize>>,
) -> Option<()> {
    let stmt = &tokens[start..end];
    if let [tag, name] = stmt {
        if matches!(tag.text(src), "struct" | "enum" | "union")
            && name.tag == 2
            && ordinary_name(name.text(src))
        {
            return Some(());
        }
    }
    let external = stmt.first()?.text(src) == "extern";
    let head = &stmt[usize::from(external)..];
    if let Some(open) = head.iter().position(|t| t.text(src) == "(") {
        let name = head.get(open.checked_sub(1)?)?;
        let close = head.last()?;
        if name.tag != 1 || head[open].mate as usize != end - 1 || close.text(src) != ")" {
            return None;
        }
        ty(src, &head[..open], true)?;
        let params = &head[open + 1..head.len() - 1];
        if !params.is_empty() {
            for arg in params.split(|t| t.text(src) == ",") {
                ty(src, arg, false)?;
            }
        }
        masks.push(name.start as usize..close.end as usize);
        return Some(());
    }
    if !external {
        return None;
    }
    ty(src, head, true)
}

pub(super) fn parse(file: &File, tokens: &[Token]) -> Option<Parsed> {
    let src = std::str::from_utf8(&file.content).ok()?;
    let cpp = file.language == "C++";
    let header = file
        .path
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("h"));
    if (!cpp && file.language != "C")
        || (header && (cpp || c::needs_header_probe(src, tokens)))
        || src.contains(['\0', '\u{b}', '\u{c}'])
    {
        return None;
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut branches = Vec::new();
    let mut masks = Vec::new();
    let mut prior = 0;
    let mut line = 1;
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i];
        let raw = t.text(src);
        if matches!(t.kind, 5 | 6) {
            if raw.contains('#')
                || (cpp && raw.contains("using"))
                || (t.kind == 6
                    && matches!(
                        src.as_bytes().get(t.end as usize),
                        Some(b'/' | b'"' | b'\'')
                    ))
            {
                return None;
            }
            i += 1;
            continue;
        }
        if t.kind != 7 {
            // c_family::mask blanks ordinary C lines in the alternative
            // branch. Directives still reach the macro supplement.
            if !cpp && branches.contains(&true) {
                i += 1;
                continue;
            }
            if cpp || t.kind != 1 {
                return None;
            }
            let start = t.start as usize;
            line += src[prior..start].bytes().filter(|&b| b == b'\n').count();
            prior = start;
            if matches!(raw, "enum" | "struct" | "union")
                && tokens.get(i + 2).is_some_and(|t| t.text(src) == "{")
            {
                i = aggregate::record(src, tokens, i, line, &mut out)?;
                continue;
            }
            let end = i + tokens[i..].iter().position(|t| t.text(src) == ";")?;
            if t.tag == 6 && raw == "typedef" {
                // The grammar supplement uses the trailing alias only for
                // a literal space. A tab selects a different name fallback.
                if src.as_bytes().get(t.end as usize) != Some(&b' ') {
                    return None;
                }
                aggregate::alias(src, &tokens[i..=end], line, &mut out)?;
            } else {
                declaration(src, tokens, i, end, &mut masks)?;
            }
            i = end + 1;
            continue;
        }
        let start = t.start as usize;
        let before = &src[prior..start];
        if !before
            .rsplit('\n')
            .next()?
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t'))
            || src.as_bytes().get(t.end as usize) != Some(&b'\n')
        {
            return None;
        }
        line += before.bytes().filter(|&b| b == b'\n').count();
        prior = t.end as usize;
        i += 1;
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if !raw
            .bytes()
            .all(|b| b == b'\t' || (b' '..=b'~').contains(&b))
            || raw.contains(['\\', '`'])
        {
            return None;
        }
        let raw = raw.trim_end();
        let clean = contents(raw)?;
        if t.tag == 4 && c::literal_include(clean) {
            continue;
        }
        let after = clean.strip_prefix('#')?.trim_start();
        let (word, body) = after.split_once([' ', '\t']).unwrap_or((after, ""));
        let body = body.trim_start();
        // The CPU branch mask splits the raw directive on whitespace.
        // A glued comment such as #else/*...*/ changes that token.
        if matches!(word, "else" | "endif")
            && raw.strip_prefix('#')?.split_ascii_whitespace().next() != Some(word)
        {
            return None;
        }
        match word {
            "ifdef" | "ifndef" if ident(body) && branches.len() < 32 => branches.push(false),
            "if" if ident(body) && branches.len() < 32 => branches.push(false),
            "else" if body.is_empty() && !*branches.last()? => *branches.last_mut()? = true,
            "endif" if body.is_empty() => {
                branches.pop()?;
            }
            "undef" if ident(body) => {}
            "define" if t.tag == 5 => {
                let name = macro_name(body)?;
                if !seen.insert(name) {
                    continue;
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
            _ => return None,
        }
    }
    if !branches.is_empty() {
        return None;
    }
    out.sort_unstable_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));
    masks.reverse();
    Some(Parsed {
        entities: out,
        call_exclusions: if cpp {
            Exclusions::default()
        } else {
            Exclusions::Native(masks)
        },
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(path: &str, text: Vec<u8>) -> File {
        File {
            path: path.into(),
            language: if path.ends_with(".c") || path.ends_with(".h") {
                "C".into()
            } else {
                "C++".into()
            },
            bytes: text.len(),
            content: text,
            ..Default::default()
        }
    }

    fn parity(f: &mut File, got: Parsed) -> bool {
        let lang = f.language.clone();
        let cpu = crate::syntax::c_family::declarations(f, true);
        if lang != f.language
            || !cpu.failures.is_empty()
            || serde_json::to_value(&got.entities).unwrap()
                != serde_json::to_value(&cpu.entities).unwrap()
            || !matches!((&got.call_exclusions,&cpu.call_exclusions),(Exclusions::Native(a), Exclusions::Native(b)) if a==b)
        {
            if let Some(diff) =
                got.entities.iter().zip(&cpu.entities).find(|(a, b)| {
                    serde_json::to_value(a).unwrap() != serde_json::to_value(b).unwrap()
                })
            {
                eprintln!("First entity difference: {diff:?}");
            } else if let (Exclusions::Native(a), Exclusions::Native(b)) =
                (&got.call_exclusions, &cpu.call_exclusions)
            {
                eprintln!("Call exclusions {:?} vs {:?}", a, b);
            }
            eprintln!(
                "Mismatch {} lang={} cpu errors={} cpu rows={} native rows={}",
                f.path,
                f.language,
                cpu.failures.len(),
                cpu.entities.len(),
                got.entities.len()
            );
            return false;
        }
        true
    }

    #[test]
    fn header_directive_contract() {
        if !crate::next::gpu::available() {
            return;
        }
        for (ok,path,src) in [
            (true,"record.h","struct device { int x; unsigned long flags; char *name; };\n"),
            (true,"types.h","typedef struct device *handle_t;\nenum Mode { START, END = 2, };\n"),
            (true,"fields.h","struct device {\n const char *name;\n struct node *next;\n};\n"),
            (false,"bad.h","struct x { int invalid } ;\n"),
            (false,"bad.h","typedef\thrt_address\tsys_address;\n"),
            (false,"bad.h","enum X { A,,B };\n"),
            (false,"masked.h","enum X { IPA_CS_OFFLOAD_INLINE = 0x1, };\n"),
            (true,"plain.h","/* public */\n#ifndef HEADER_H\n#define HEADER_H\n#define FIRST 0x1b\n#define SECOND FIRST\n#endif\n"),
            (true,"plain.h","#define FIRST 23\n// intervening comment\n#define FLAG\n"),
            (true,"plain.h","#ifndef H_H\n#define H_H\n#include <linux/types.h> // ABI\n#define MASK(n) (1U << (n)) /* bit */\n#endif /* H_H */\n"),
            (true,"api.h","struct device;\nextern const struct device *get_device(int id);\nvoid remove_device(struct device *dev);\n"),
            (true,"api.h","#ifdef CONFIG_X\nint get(int val);\n#else\nvoid put(void);\n#endif\n"),
            (true,"api.h","#define DUP 1\n#undef DUP\n#define DUP 2\n"),
            (true,"simple.hpp","#ifndef API_H\n# define API_H\n#define VALUE(x) ((x)+1)\n#endif\n"),
            (false,"bad.h","/*\n#define FOO 42\n*/\n"),
            (false,"bad.h","#ifndef MISSING\n#define MISSING\n"),
            (false,"bad.h","#define VALUE 1"),
            (false,"bad.h","#define 3BAD 4\n"),
            (false,"bad.h","#define F(x,) x\n"),
            (false,"bad.h","#define F(x x\n"),
            (false,"bad.h","#ifdef FLAG\n#else\n#else\n#endif\n"),
            (false,"bad.h","#ifdef FLAG\n#else/* x */\nvoid f(void);\n#endif\n"),
            (false,"bad.h","#if 0\n#define HIDDEN 4\n#endif\n"),
            (false,"bad.h","int (*callback)(int);\n"),
            (false,"bad.h","int bad(int,);\n"),
            (false,"bad.h","int bad(int x)\n"),
            (false,"bad.h","void wrong(int x y);\n"),
            (false,"bad.h","extern \"C\" void call();\n"),
        ] {
            let mut f=source(path,src.as_bytes().to_vec());
            let tokens=super::super::test_tokens(&f).unwrap();
            let got=parse(&f,&tokens);
            assert_eq!(got.is_some(),ok,"{src}");
            if let Some(got)=got{assert!(parity(&mut f,got),"{src}");}
        }
    }

    // Explicit opt-in because a real source directory is required. Exercise
    // the production GPU filter and batching, then compare only accepted files.
    #[test]
    #[ignore = "requires ENTIRE_GRAPH_GPU_C_FIXTURE pointing at a flat source directory and Metal"]
    fn full_c_directory_parity() {
        let root = std::env::var_os("ENTIRE_GRAPH_GPU_C_FIXTURE").unwrap();
        let mut accepted = 0;
        let mut mismatches = 0;
        let mut entities = 0;
        let mut check = |files: &mut Vec<File>| {
            super::super::prepare(files, true, |_, f, p| {
                accepted += 1;
                entities += p.entities.len();
                mismatches += usize::from(!parity(f, p));
            });
            assert!(
                files.iter().all(|f| f.failures.is_empty()),
                "guarded GPU parse failed"
            );
            files.clear();
        };
        let mut files = Vec::new();
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if !matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("c" | "cpp" | "cc" | "h" | "hpp")
            ) {
                continue;
            }
            files.push(source(
                path.file_name().unwrap().to_str().unwrap(),
                std::fs::read(&path).unwrap(),
            ));
            if files.len() == 1024 {
                check(&mut files);
            }
        }
        if !files.is_empty() {
            check(&mut files);
        }
        eprintln!("{accepted} accepted, {entities} entities, {mismatches} mismatches");
        assert!(accepted > 0);
        assert_eq!(mismatches, 0);
    }
}
