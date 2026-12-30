//! JS/TS declarations, bounded callable bodies and static decorator metadata.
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

// Angular metadata is an object of statically named properties. Accept
// nested arrays and objects, but no computed names, spreads or calls.
// Keep recursion independent of the shader's delimiter nesting capacity.
fn data<'a>(tokens: &'a [Token], text: &str, depth: u8) -> Option<&'a [Token]> {
    let (value, mut rest) = tokens.split_first()?;
    let word = value.text(text);
    if matches!(word, "[" | "{") {
        if depth == 0 || value.mate == u32::MAX {
            return None;
        }
        let end = if word == "[" { "]" } else { "}" };
        while rest.first()?.text(text) != end {
            if word == "{" {
                let [key, colon, more @ ..] = rest else {
                    return None;
                };
                if key.kind != 1 || colon.text(text) != ":" {
                    return None;
                }
                rest = more;
            }
            rest = data(rest, text, depth - 1)?;
            if rest.first()?.text(text) == "," {
                rest = &rest[1..];
            } else if rest.first()?.text(text) != end {
                return None;
            }
        }
        return Some(&rest[1..]);
    }
    let ok = match value.kind {
        1 => name(*value, text) || matches!(word, "true" | "false" | "null"),
        2 => (word == "0" || !word.starts_with('0')) && word.bytes().all(|c| c.is_ascii_digit()),
        3 => !word.contains('\\'),
        _ => false,
    };
    ok.then_some(rest)
}

fn decorator<'a>(tokens: &'a [Token], text: &str) -> Option<&'a [Token]> {
    let [at, ident, open, rest @ ..] = tokens else {
        return None;
    };
    if at.text(text) != "@"
        || !matches!(
            ident.text(text),
            "Component" | "Directive" | "Pipe" | "Injectable" | "NgModule"
        )
        || open.text(text) != "("
        || open.mate == u32::MAX
    {
        return None;
    }
    let tail = match rest.first()?.text(text) {
        "{" => data(rest, text, 12)?,
        ")" => rest,
        _ => return None,
    };
    let (close, more) = tail.split_first()?;
    (close.text(text) == ")").then_some(more)
}

// A literal return cannot introduce module bindings, nested declarations,
// member access or additional call sites.
fn function<'a>(
    src: &Source<'_>,
    tokens: &'a [Token],
    ts: bool,
    owner: Option<&str>,
    out: &mut Parsed,
) -> Option<&'a [Token]> {
    let text = src.text;
    let first = *tokens.first()?;
    let (id, rest) = if owner.is_some() {
        tokens.split_first()?
    } else {
        tokens.get(1..)?.split_first()?
    };
    if !name(*id, text) || (owner.is_none() && id.tag != 1) {
        return None;
    }
    let (open, mut rest) = rest.split_first()?;
    if open.text(text) != "(" || open.mate == u32::MAX {
        return None;
    }
    let mut names = Vec::new();
    let mut types = Vec::new();
    while rest.first()?.text(text) != ")" {
        let (p, tail) = rest.split_first()?;
        if !name(*p, text) {
            return None;
        }
        names.push(p.text(text).to_owned());
        rest = tail;
        if ts && rest.first()?.text(text) == ":" {
            let ty = rest.get(1)?.text(text);
            if !primitive(ty) {
                return None;
            }
            types.push(ty);
            rest = &rest[2..];
        }
        match rest.first()?.text(text) {
            "," => rest = &rest[1..],
            ")" => break,
            _ => return None,
        }
    }
    rest = &rest[1..];
    let mut result = "";
    if ts && rest.first()?.text(text) == ":" {
        result = rest.get(1)?.text(text);
        if !primitive(result) && result != "void" {
            return None;
        }
        rest = &rest[2..];
    }
    let (body, tail) = rest.split_first()?;
    if body.text(text) != "{" || body.mate == u32::MAX || src.line(first) != src.line(*body) {
        return None;
    }
    let signature = &text[first.start as usize..body.start as usize];
    if signature.contains('/') {
        return None;
    }
    rest = tail;
    if rest.first()?.text(text) == "return" {
        let (ret, tail) = rest.split_first()?;
        rest = tail;
        if !matches!(rest.first()?.text(text), ";" | "}") {
            if src.line(*ret) != src.line(*rest.first()?) {
                return None;
            }
            rest = data(rest, text, 0)?;
        }
        if rest.first()?.text(text) == ";" {
            rest = &rest[1..];
        }
    }
    let (end, more) = rest.split_first()?;
    if end.text(text) != "}" {
        return None;
    }
    let name = id.text(text);
    let (kind, label) = match owner {
        Some(owner) => ("method", format!("{owner}.{name}")),
        None => ("function", name.to_owned()),
    };
    let mut row = src.row(kind, &label, first, *end, signature);
    row.parameter_names = Some(names);
    row.signature_types = Some(Box::new((types.join(", "), result.into())));
    out.entities.push(row);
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
        let decorated = ts && keyword == "@";
        if decorated {
            rest = decorator(rest, text)?;
        }
        let export = rest.first()?;
        let exported = export.text(text) == "export";
        let tail = if exported { &rest[1..] } else { rest };
        if decorated && (!exported || tail.first()?.text(text) != "class") {
            return None;
        }
        if tail.first()?.text(text) == "function" {
            rest = function(&src, tail, ts, None, &mut out)?;
            continue;
        }
        let (first, tail) = tail.split_first()?;
        let (id, tail) = tail.split_first()?;
        if !name(*id, text) || src.line(*export) != src.line(*id) {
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
                if exported {
                    out.entities.push(src.row(
                        "variable",
                        label,
                        *id,
                        *value,
                        src.between(*id, *value),
                    ));
                }
                rest = more;
            }
            "type" if ts && id.tag == 2 => {
                if rest.first()?.text(text) != "=" {
                    return None;
                }
                rest = &rest[1..];
                loop {
                    let (ty, tail) = rest.split_first()?;
                    let raw = ty.text(text);
                    if !primitive(raw)
                        && !(ty.kind == 3 && raw.starts_with(['\'', '"']) && !raw.contains('\\'))
                    {
                        return None;
                    }
                    rest = tail;
                    if rest.first()?.text(text) != "|" {
                        break;
                    }
                    rest = &rest[1..];
                }
                let (semi, more) = rest.split_first()?;
                if semi.text(text) != ";" {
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
                    if kind == "class" {
                        if rest.get(1)?.text(text) == "(" {
                            rest = function(&src, rest, ts, Some(label), &mut out)?;
                            continue;
                        }
                        let begin = *rest.first()?;
                        if ts && begin.text(text) == "readonly" {
                            rest = &rest[1..];
                        }
                        let (field, tail) = rest.split_first()?;
                        if !name(*field, text)
                            || matches!(field.text(text), "constructor" | "abstract" | "declare")
                        {
                            return None;
                        }
                        rest = tail;
                        let mut end = *field;
                        let mut annotation = "";
                        if ts && rest.first()?.text(text) == ":" {
                            end = *rest.get(1)?;
                            if !primitive(end.text(text)) {
                                return None;
                            }
                            annotation = src.between(*rest.first()?, end);
                            rest = &rest[2..];
                        }
                        if rest.first()?.text(text) == "=" {
                            let values = rest.get(1..)?;
                            rest = data(values, text, 0)?;
                            end = values[0];
                        }
                        if rest.first()?.text(text) != ";" || src.line(begin) != src.line(end) {
                            return None;
                        }
                        let mut row = src.field(label, *field, end, annotation);
                        row.source_start_byte = begin.start as usize;
                        if annotation.is_empty() {
                            row.signature = field.text(text).to_owned();
                            row.fingerprint = crate::model::hash(&row.signature);
                        }
                        fields.push(row);
                        rest = &rest[1..];
                        continue;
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
        ("TypeScript","component.ts","import {Component} from './a';\n@Component({template: '<b>hello</b>', standalone: true, imports: [CommonModule]})\nexport class Hello {\n readonly name: string = 'Joe';\n size = 9;\n hello() { return 1; }\n}\nfunction Fn(a: string): number {return 42;}\nexport function Empty() {}\nconst a = 3;\n"),
        ("JavaScript","index.js","export function test(a) {return a;}\nfunction empty() {}\nclass Name {foo = 3;}\n"),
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
                "export type Id = number /* unit */;\nexport type Color = 'red' | 'black';\n",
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
        "@Component({imports: [...deps]}) export class Foo {}",
        "@Component({template: tag()}) export class Foo {}",
        "export function f() { return g(); }",
        "export function f(a = secret) {}",
        "class Foo { f() { return this.id; } }",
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
