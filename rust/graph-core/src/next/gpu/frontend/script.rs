//! Declaration-only JS/TS modules without closure, call or binding facts.
//! Unsupported syntax rejects the whole file before any entity is published.
use super::{go::Source, Token};
use crate::model::{File, Parsed};

fn name(t: Token, text: &str) -> bool {
    t.kind == 1
        && !matches!(
            t.text(text),
            "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "function"
                | "if"
                | "import"
                | "in"
                | "instanceof"
                | "new"
                | "null"
                | "return"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "typeof"
                | "var"
                | "void"
                | "while"
                | "with"
                | "yield"
                | "await"
                | "let"
                | "static"
                | "implements"
                | "interface"
                | "package"
                | "private"
                | "protected"
                | "public"
        )
}

fn primitive(word: &str) -> bool {
    matches!(
        word,
        "number" | "string" | "boolean" | "unknown" | "any" | "never" | "undefined"
    )
}

// The Metal pass marks the source literal of a static module declaration.
// The ordinary linker consumes exact byte ranges only for imports. Re-exports
// are collected by the module index, independently of declaration extraction.
fn module<'a>(tokens: &'a [Token], text: &str, ts: bool, out: &mut Parsed) -> Option<&'a [Token]> {
    let (keyword, mut rest) = tokens.split_first()?;
    let import = keyword.text(text) == "import";
    let word = |t: &Token| t.text(text);
    let side_effect = import && rest.first()?.kind == 3;
    if !side_effect {
        let type_only = ts && word(rest.first()?) == "type";
        if type_only {
            rest = &rest[1..];
        }
        let mut bound = false;
        if import && name(*rest.first()?, text) {
            rest = &rest[1..];
            bound = true;
            if word(rest.first()?) == "," && !type_only {
                rest = &rest[1..];
                bound = false;
            }
        }
        if !bound {
            let (open, tail) = rest.split_first()?;
            rest = tail;
            match word(open) {
                "*" => {
                    if word(rest.first()?) == "as" {
                        if !name(*rest.get(1)?, text) {
                            return None;
                        }
                        rest = &rest[2..];
                    } else if import {
                        return None;
                    }
                }
                "{" if open.mate != u32::MAX => {
                    while word(rest.first()?) != "}" {
                        if ts
                            && !type_only
                            && word(rest.first()?) == "type"
                            && !matches!(word(rest.get(1)?), "as" | "," | "}")
                        {
                            rest = &rest[1..];
                        }
                        let (id, tail) = rest.split_first()?;
                        rest = tail;
                        // In TS export lists 'type' can also begin a modifier.
                        // Let the dialect parser disambiguate a bare binding.
                        if ts && word(id) == "type" {
                            return None;
                        }
                        let alias = word(rest.first()?) == "as";
                        if !(name(*id, text) || (alias && word(id) == "default")) {
                            return None;
                        }
                        if alias {
                            let local = rest.get(1)?;
                            if !(name(*local, text) || (!import && word(local) == "default")) {
                                return None;
                            }
                            rest = &rest[2..];
                        }
                        match word(rest.first()?) {
                            "," => rest = &rest[1..],
                            "}" => break,
                            _ => return None,
                        }
                    }
                    rest = &rest[1..];
                    if !import && word(rest.first()?) == ";" {
                        return Some(&rest[1..]);
                    }
                }
                _ => return None,
            }
        }
        if word(rest.first()?) != "from" {
            return None;
        }
        rest = &rest[1..];
    }
    let [path, semi, more @ ..] = rest else {
        return None;
    };
    if path.kind != 3
        || path.tag != 4
        || !word(path).starts_with(['\'', '"'])
        || word(path).contains('\\')
        || word(semi) != ";"
    {
        return None;
    }
    if import {
        out.import_sites.as_mut()?.declarations.insert(
            keyword.start as usize,
            path.start as usize + 1..path.end as usize - 1,
        );
    }
    Some(more)
}

pub(in crate::next) fn parse(file: &mut File, tokens: &[Token], _full: bool) -> Option<Parsed> {
    let text = std::str::from_utf8(&file.content).ok()?;
    let src = Source::new(text, tokens)?;
    let ts = file.language == "TypeScript";
    let mut out = Parsed {
        import_sites: Some(Box::default()),
        ..Default::default()
    };
    let mut rest = src.tokens.as_slice();
    while !rest.is_empty() {
        let keyword = rest.first()?.text(text);
        if keyword == "import"
            || (keyword == "export"
                && (matches!(rest.get(1)?.text(text), "{" | "*")
                    || (ts
                        && rest.get(1)?.text(text) == "type"
                        && matches!(rest.get(2)?.text(text), "{" | "*"))))
        {
            rest = module(rest, text, ts, &mut out)?;
            continue;
        }
        let (export, tail) = rest.split_first()?;
        let (first, tail) = tail.split_first()?;
        let (id, tail) = tail.split_first()?;
        if export.text(text) != "export" || !name(*id, text) || src.line(*export) != src.line(*id) {
            return None;
        }
        let label = id.text(text);
        rest = tail;
        match first.text(text) {
            "const" | "var" | "let" if id.tag == 3 => {
                if ts && rest.first()?.text(text) == ":" {
                    if !primitive(rest.get(1)?.text(text)) {
                        return None;
                    }
                    rest = &rest[2..];
                }
                let [eq, value, semi, more @ ..] = rest else {
                    return None;
                };
                if eq.text(text) != "="
                    || semi.text(text) != ";"
                    || src.line(*id) != src.line(*semi)
                {
                    return None;
                }
                let raw = value.text(text);
                let literal = match value.kind {
                    1 => matches!(raw, "true" | "false" | "null"),
                    2 => {
                        (raw == "0" || !raw.starts_with('0'))
                            && raw.bytes().all(|c| c.is_ascii_digit())
                    }
                    3 => raw.starts_with(['\'', '"']) && !raw.contains('\\'),
                    _ => false,
                };
                if !literal {
                    return None;
                }
                out.entities.push(src.row(
                    "variable",
                    label,
                    *id,
                    *value,
                    src.between(*id, *value),
                ));
                rest = more;
            }
            "type" if ts && id.tag == 2 => {
                let [eq, ty, semi, more @ ..] = rest else {
                    return None;
                };
                if eq.text(text) != "=" || !primitive(ty.text(text)) || semi.text(text) != ";" {
                    return None;
                }
                out.entities.push(src.row(
                    "type",
                    label,
                    *first,
                    *semi,
                    &text[first.start as usize..semi.start as usize],
                ));
                rest = more;
            }
            kind @ ("interface" | "class") if id.tag == 2 && (ts || kind == "class") => {
                let (open, more) = rest.split_first()?;
                if open.text(text) != "{" || open.mate == u32::MAX {
                    return None;
                }
                rest = more;
                let mut fields = Vec::new();
                while rest.first()?.text(text) != "}" {
                    if kind != "interface" {
                        return None;
                    }
                    let begin = *rest.first()?;
                    if begin.text(text) == "readonly" {
                        rest = &rest[1..];
                    }
                    let (field, tail) = rest.split_first()?;
                    // The TypeScript grammar treats abstract as a modifier here.
                    if !name(*field, text) || field.text(text) == "abstract" {
                        return None;
                    }
                    rest = tail;
                    if rest.first()?.text(text) == "?" {
                        rest = &rest[1..];
                    }
                    let [colon, ty, semi, more @ ..] = rest else {
                        return None;
                    };
                    if colon.text(text) != ":"
                        || !primitive(ty.text(text))
                        || semi.text(text) != ";"
                        || src.line(begin) != src.line(*ty)
                    {
                        return None;
                    }
                    let mut row = src.field(label, *field, *ty, src.between(*colon, *ty));
                    row.source_start_byte = begin.start as usize;
                    fields.push(row);
                    rest = more;
                }
                out.entities.push(src.row(
                    kind,
                    label,
                    *first,
                    *rest.first()?,
                    &text[first.start as usize..open.start as usize],
                ));
                out.entities.extend(fields);
                rest = &rest[1..];
            }
            _ => return None,
        }
    }
    if src.tokens.is_empty() {
        return None;
    }
    out.entities.sort_by(|a, b| {
        a.start_line
            .cmp(&b.start_line)
            .then_with(|| a.name.cmp(&b.name))
    });
    Some(out)
}

#[test]
fn static_module_declarations_match_cpu() {
    if !crate::next::gpu::available() {
        return;
    }
    for (language, path, source) in [
        (
            "JavaScript",
            "index.js",
            concat!(
                "import './a'; import Default, {X as Y} from './b';\n",
                "export * from './c'; export {Default, Y};\n",
                "export const answer = 42;\n",
            ),
        ),
        (
            "TypeScript",
            "index.ts",
            concat!(
                "import type {Foo} from './a';\n",
                "export {Foo, type Bar as B} from './b';\n",
                "export type {Baz} from './c';\n",
            ),
        ),
        (
            "TypeScript",
            "types.ts",
            concat!(
                "export interface Config {\n readonly title?: string;\n enabled: boolean;\n}\n",
                "export type Id = number /* unit */;\n",
                "export class Empty /* header */ {}\n",
            ),
        ),
    ] {
        let mut file = File {
            language: language.into(),
            path: path.into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        };
        let tokens = super::test_tokens(&file).expect(path);
        let actual = parse(&mut file, &tokens, true).expect(path);
        let (_, backend) = crate::syntax::families::lookup(language).unwrap();
        let (expected, _) = backend.declarations(&mut file, true, true, None);
        assert!(
            expected.failures.is_empty(),
            "{path}: {:?}",
            expected.failures
        );
        assert_eq!(actual.import_sites, expected.import_sites, "{path}");
        assert_eq!(
            serde_json::to_value(actual.entities).unwrap(),
            serde_json::to_value(expected.entities).unwrap(),
            "{path}"
        );
    }
}

#[test]
fn unsupported_module_forms_fall_back_as_a_unit() {
    if !crate::next::gpu::available() {
        return;
    }
    for source in [
        "export const x = 3; import {x as } from './a';",
        "export * './other';",
        "export {type as T} from './other';",
        "export {one two} from './file';",
        "export type Foo = string; export const mod = import('./a');",
        "export interface Foo { x: number; broken }",
        "export interface Foo { abstract: string; }",
        "export const x = 01;",
    ] {
        let mut file = File {
            language: "TypeScript".into(),
            path: "bad.ts".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        };
        assert!(
            super::test_tokens(&file)
                .and_then(|tokens| parse(&mut file, &tokens, true))
                .is_none(),
            "{source}"
        );
    }
}
