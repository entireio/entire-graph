//! C-family projection of device tokens onto the fast scanner contract.
//! Tags supply names and delimiter mates supply body bounds. Unknown dialect,
//! damaged, or projection-sensitive input always declines the entire file.
use super::Token;
use crate::model::{Entity, File};

struct Line<'a> {
    raw: &'a str,
    start: usize,
    first: usize,
    end: usize,
    open: Option<usize>,
    delta: i32,
    close: bool,
    semi: bool,
    directive: bool,
}

pub(super) fn literal_include(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("#include") else {
        return false;
    };
    let rest = rest.trim();
    let Some(path) = rest
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .or_else(|| rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
    else {
        return false;
    };
    !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
}

// The lexer deliberately leaves directive contents opaque. Do not infer
// balanced brackets, stripping behavior or attributes from an opaque span.
fn safe_directive(raw: &str, text: &str, full: bool, has_lf: bool) -> bool {
    let body = text.strip_suffix('\r').unwrap_or(text);
    if !body
        .bytes()
        .all(|c| c == b'\t' || (b' '..=b'~').contains(&c))
    {
        return false;
    }
    if full {
        // A single raw line, with no adjacent comment or continued prefix.
        return has_lf && raw.trim_start_matches([' ', '\t']) == text && literal_include(body);
    }
    // A semicolon inside a directive may end a multiline tagged type
    // in the scanner, even though it cannot start a declaration.
    !body.contains(['{', '}', ';', '`'])
        && !body.trim_end().ends_with('\\')
        && ![
            "__attribute__",
            "__declspec",
            "_Alignas",
            "alignas",
            "*//",
            "*/\"",
            "*/'",
        ]
        .iter()
        .any(|word| body.contains(word))
}

fn lines<'a>(
    src: &'a str,
    tokens: &'a [Token],
    full: bool,
) -> Option<(Vec<Line<'a>>, Vec<&'a Token>)> {
    let mut live = Vec::with_capacity(tokens.len());
    let mut lines = Vec::new();
    let mut tokens = tokens.iter().peekable();
    let mut start = 0;
    for raw in src.split('\n') {
        let mut line = Line {
            raw,
            start,
            first: live.len(),
            end: 0,
            open: None,
            delta: 0,
            close: false,
            semi: false,
            directive: false,
        };
        let end = start + raw.len();
        while tokens.peek().is_some_and(|t| (t.start as usize) < end) {
            let token = tokens.next()?;
            let text = token.text(src);
            match token.kind {
                5 => continue,
                6 => {
                    // The fast scanner's first stripping pass skips the byte
                    // after a block comment. Adjacent quotes/slashes need it.
                    if matches!(
                        src.as_bytes().get(token.end as usize),
                        Some(b'/' | b'"' | b'\'' | b'`')
                    ) {
                        return None;
                    }
                    continue;
                }
                7 => {
                    if !safe_directive(raw, text, full, end < src.len()) {
                        return None;
                    }
                    line.directive = true;
                    continue;
                }
                _ if full => return None,
                3 => continue,
                4 => match text {
                    "{" => {
                        line.open.get_or_insert(live.len());
                        line.delta += 1;
                    }
                    "}" => {
                        line.close = true;
                        line.delta -= 1;
                    }
                    ";" => line.semi = true,
                    _ => {}
                },
                1 if matches!(
                    text,
                    "__attribute__" | "__declspec" | "_Alignas" | "alignas"
                ) =>
                {
                    return None
                }
                1 | 2 => {}
                _ => return None,
            }
            live.push(token);
        }
        line.end = live.len();
        lines.push(line);
        start = end + 1;
    }
    tokens.next().is_none().then_some((lines, live))
}

fn declaration(kind: &str, name: &str, start: usize, end: usize, lines: &[Line<'_>]) -> Entity {
    Entity {
        kind: kind.into(),
        name: name.into(),
        start_line: start + 1,
        end_line: end,
        signature: lines[start]
            .raw
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        ..Default::default()
    }
}

// The reference scanner requires at least one subsequent physical line for
// a function body, even for a definition with both braces on the same line.
fn end_line(lines: &[Line<'_>], start: usize, body: bool) -> usize {
    let mut depth = 0;
    for (i, line) in lines.iter().enumerate().skip(start) {
        depth += line.delta;
        if depth <= 0
            && if body {
                i > start
            } else {
                line.semi || line.close
            }
        {
            return i + 1;
        }
    }
    if body {
        lines.len()
    } else {
        start + 1
    }
}

fn function<'a>(src: &'a str, prefix: &[&Token]) -> Option<Option<&'a str>> {
    if prefix.iter().any(|t| t.text(src) == "=") {
        return Some(None);
    }
    let Some(close) = prefix.iter().rposition(|t| t.text(src) == ")") else {
        return Some(None);
    };
    if prefix[close + 1..].iter().any(|t| t.kind != 1) {
        return Some(None);
    }
    if prefix[..close]
        .iter()
        .any(|t| matches!(t.text(src), ";" | "{" | "}"))
    {
        return None;
    }
    let open = prefix.iter().position(|t| t.text(src) == "(")?;
    let name = prefix[open.checked_sub(1)?];
    if name.kind != 1 || name.tag != 1 {
        return None;
    }
    let name = name.text(src);
    if matches!(
        name,
        "alignof"
            | "catch"
            | "do"
            | "for"
            | "if"
            | "return"
            | "sizeof"
            | "switch"
            | "typeof"
            | "while"
    ) {
        return Some(None);
    }
    Some(Some(name))
}

// Conservatively recognize every decisive marker in c_family::classify,
// including nested declarators, without stripping the file on the CPU.
pub(super) fn needs_header_probe(src: &str, tokens: &[Token]) -> bool {
    if src.contains("\"C\"") || src.contains("template") {
        return true;
    }
    let aggregate = src.contains("struct") || src.contains("union");
    let mut braces = 0usize;
    for token in tokens {
        let text = token.text(src);
        match token.kind {
            7 if text.starts_with("#import")
                || text.contains(['&', ':', '{', '}'])
                || (aggregate && braces != 0 && text.contains('(')) =>
            {
                return true
            }
            1 if matches!(text, "namespace" | "using" | "auto" | "class") => return true,
            4 => match text {
                "@" | "&" | ":" => return true,
                "{" => braces += 1,
                "}" => braces = braces.saturating_sub(1),
                "(" if aggregate && braces != 0 => return true,
                _ => {}
            },
            _ => {}
        }
    }
    false
}

pub(in crate::next) fn parse(file: &File, tokens: &[Token], full: bool) -> Option<Vec<Entity>> {
    let src = std::str::from_utf8(&file.content).ok()?;
    let header = file
        .path
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("h"));
    let cpp = file.language == "C++";
    if !cpp && file.language != "C" {
        return None;
    }
    // A header that might change dialect must reach the normal probe. In
    // particular, a C++ .h always uses the grammar even in fast mode.
    if header && (cpp || needs_header_probe(src, tokens)) {
        return None;
    }
    if cpp
        && ([
            "namespace",
            "class",
            "struct",
            "union",
            "enum",
            "__launch_bounds__",
        ]
        .iter()
        .any(|s| src.contains(s)))
    {
        return None;
    }
    if src.contains("[[") || src.contains(['\u{b}', '\0']) {
        return None;
    }
    let (lines, live) = lines(src, tokens, full)?;
    if full {
        // No declarations, attributes or conditional compilation. Literal
        // includes are resolved by the normal import pass.
        return Some(Vec::new());
    }
    let mut result = Vec::new();
    // Tagged types intentionally include lines inside ordinary functions.
    // Type-depth starts only with typedefs. Directive braces are declined.
    let mut type_depth = 0i32;
    for (i, line) in lines.iter().enumerate() {
        let here = &live[line.first..line.end];
        if type_depth > 0 || here.is_empty() {
            type_depth = (type_depth + line.delta).max(0);
            continue;
        }
        let typedef = here[0].text(src) == "typedef";
        if typedef && (here[0].tag != 6 || src.as_bytes().get(here[0].end as usize) != Some(&b' '))
        {
            return None;
        }
        if let [first, name, ..] = &here[usize::from(typedef)..] {
            let kind = first.text(src);
            if matches!(kind, "class" | "struct" | "enum" | "union") && name.kind == 1 {
                if name.tag != 2 {
                    return None;
                }
                result.push(declaration(
                    kind,
                    name.text(src),
                    i,
                    end_line(&lines, i, false),
                    &lines,
                ));
            }
        }
        if typedef {
            let end = end_line(&lines, i, false);
            let tail = &live[lines[end - 1].first..lines[end - 1].end];
            let [.., name, semi] = tail else {
                return None;
            };
            if semi.text(src) != ";" || name.kind != 1 {
                return None;
            }
            result.push(declaration("type", name.text(src), i, end, &lines));
            type_depth = line.delta.max(0);
        }
    }
    let mut i = 0;
    let mut pending = None;
    let mut depth = 0i32;
    while i < lines.len() {
        let line = &lines[i];
        if depth != 0 {
            depth = (depth + line.delta).max(0);
        } else if line.first == line.end || line.directive {
            pending = None;
        } else {
            let start = *pending.get_or_insert(i);
            if let Some(open) = line.open {
                pending = None;
                if let Some(name) = function(src, &live[lines[start].first..open])? {
                    let mate = tokens.get(live[open].mate as usize)?;
                    let close = lines.partition_point(|l| l.start <= mate.start as usize);
                    if close == 0 || mate.text(src) != "}" {
                        return None;
                    }
                    let end = if close > i + 1 && lines[close - 1].open.is_none() {
                        close
                    } else {
                        end_line(&lines, i, true)
                    };
                    let entity = declaration("function", name, start, end, &lines);
                    if !cpp && crate::syntax::c_family::requires_projection(&entity.signature, name)
                    {
                        return None;
                    }
                    result.push(entity);
                    i = end;
                    continue;
                }
                depth += line.delta;
            } else if line.semi {
                pending = None;
            }
        }
        i += 1;
    }
    result.sort_unstable_by(|a, b| {
        (a.start_line, &a.kind, &a.name).cmp(&(b.start_line, &b.kind, &b.name))
    });
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(path: &str, language: &str, source: &str) -> File {
        File {
            path: path.into(),
            language: language.into(),
            content: source.as_bytes().to_vec(),
            bytes: source.len(),
            ..Default::default()
        }
    }
    #[test]
    fn c_device_tokens_match_scanner() {
        if !crate::next::gpu::available() {
            return;
        }
        for (path,language,full,source) in [
            ("entry.c","C",false,"static int add(int x, int y)\n{\n return x+y;\n}\n"),
            ("pair.c","C",false,"int a(void) { return 4; }\nint b(void) { return 3; }\n"),
            ("types.h","C",false,"/* SPDX-License-Identifier: GPL-2.0 */\n#ifndef TYPES_H\n#define TYPES_H\ntypedef struct Pair {\n int x;\n int y;\n} Pair;\n#endif /* TYPES_H */\n"),
            ("macro.h","C",false,"#define CONST_VALUE (42)\n#define INCR(x) ((x) + 1)\n"),
            ("task.c","C",false,"struct task *run(struct task *t)\n{\n struct job *j;\n if(t) { done(j); }\n return t;\n}\n"),
            ("plain.cpp","C++",false,"// unit\r\nint value(int i)\r\n{\r\n return i;\r\n}\r\n"),
            ("header.h","C",true,"/* ordinary comment */\n#include <linux/types.h>\n"),
            ("empty.cpp","C++",true,"// no declarations\n")
        ] {
            let mut f=file(path,language,source);
            let tokens=super::super::test_tokens(&f).unwrap_or_else(||panic!("GPU tokenization failed for {path}"));
            let got=parse(&f,&tokens,full).unwrap_or_else(||panic!("declined {path}"));
            let cpu=crate::syntax::c_family::declarations(&mut f,full);
            assert!(cpu.failures.is_empty(),"{path}");
            assert_eq!(language,f.language,"{path}");
            assert_eq!(serde_json::to_value(got).unwrap(),serde_json::to_value(cpu.entities).unwrap(),"{path}");
        }
    }

    #[test]
    fn c_dialect_and_diagnostics_decline_before_publication() {
        if !crate::next::gpu::available() {
            return;
        }
        for (path, lang, full, source) in [
            ("x.h", "C", false, "class X { int f(); };\n"),
            ("x.h", "C", false, "#import <Foundation/Foundation.h>\n"),
            ("x.c", "C", true, "int x(void) { return 1; }\n"),
            ("x.c", "C", false, "int __init start(void) { return 0; }\n"),
            (
                "x.c",
                "C",
                false,
                "__attribute__((cold)) void f(void) { }\n",
            ),
            (
                "x.cpp",
                "C++",
                false,
                "namespace N { int f() { return 0; } }\n",
            ),
            ("x.c", "C", true, "/* leading */ #include <a.h>\n"),
            ("x.c", "C", true, "#include <a.h> /* trailing */\n"),
            ("x.c", "C", true, "#include <a.h>"),
            ("x.c", "C", true, "#include\u{a0}<a.h>\n"),
            ("x.c", "C", true, "#include\r<a.h>\n"),
            ("x.c", "C", true, "/* hidden \0 */\n"),
            (
                "x.c",
                "C",
                false,
                "#define FOO __attribute__((\nint f(void);\n",
            ),
            ("x.c", "C", false, "#define A(x) x \\  \nint f() {}\n"),
            ("x.c", "C", false, "#define A /* x */\"/*\"\nint f() {}\n"),
            ("x.c", "C", false, "struct x\n#define END ;\n;\n"),
            (
                "x.h",
                "C",
                false,
                "struct X {\n#define F(x) (x)\nint x;\n};\n",
            ),
            ("x.c", "C", false, "int broken( {\n"),
        ] {
            let f = file(path, lang, source);
            assert!(
                super::super::test_tokens(&f)
                    .and_then(|t| parse(&f, &t, full))
                    .is_none(),
                "{source}"
            );
        }
    }
}
