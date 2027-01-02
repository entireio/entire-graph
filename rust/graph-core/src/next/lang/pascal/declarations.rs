//! Pascal and Object Pascal share a case-insensitive, semicolon-delimited
//! declaration syntax. Preserve spelling and byte ranges in public symbols.
use crate::model::*;
use crate::next::pattern::Regex;
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};
#[path = "project.rs"]
mod project;
pub(crate) use project::Project;

#[derive(Clone, Copy, Default)]
struct Token<'a> {
    text: &'a str,
    offset: usize,
    line: usize,
}

impl Token<'_> {
    fn is(self, word: &str) -> bool {
        self.text.eq_ignore_ascii_case(word)
    }
    fn ident(self) -> bool {
        self.text
            .starts_with(|c: char| c == '_' || c.is_alphabetic())
    }
    fn end(self) -> usize {
        self.offset + self.text.len()
    }
}

// Compiler and target flags are unknown. Only definitions encountered in
// active source affect this scan. Never leak them into a different unit.
fn directive_symbol(argument: &str) -> Option<String> {
    let mut bytes = argument.bytes();
    let first = bytes.next()?;
    ((first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then(|| argument.to_ascii_lowercase())
}

fn defined_condition(argument: &str, symbols: &HashSet<String>) -> bool {
    // Only a complete defined(NAME) expression. A partial match inside
    // arithmetic or a compound boolean expression could select a wrong arm.
    let Some((op, rest)) = argument.split_once('(') else {
        return false;
    };
    op.trim_end().eq_ignore_ascii_case("defined")
        && rest
            .strip_suffix(')')
            .and_then(|s| directive_symbol(s.trim()))
            .is_some_and(|name| symbols.contains(&name))
}

fn tokens(source: &str) -> impl Iterator<Item = Token<'_>> {
    tokens_with_mode(source, |_| {})
}

enum ModeHint<'a> {
    Active(&'a str),
    GuardedDelphi,
}

// Track the exact IFDEF FPC / MODE DELPHI / ENDIF idiom. Both compilers
// use Delphi semantics here, without enabling the inactive source branch.
fn tokens_with_mode(
    source: &str,
    mut on_mode: impl FnMut(ModeHint<'_>),
) -> impl Iterator<Item = Token<'_>> {
    static LEX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?s)//[^\n]*|\{[^}]*(?:\}|$)|\(\*.*?(?:\*\)|$)|",
            r"'(?:''|[^'\r\n])*'?|[\pL_]\w*|:=|[^\s\x{feff}]"
        ))
    });
    enum Guard {
        IfdefFpc,
        ModeDelphi,
    }
    let mut guard = None;
    let mut symbols = HashSet::new();
    let mut conditions = vec![];
    let mut enabled = true;
    let mut line = 1;
    let mut prev = 0;
    LEX.find_iter(source).filter_map(move |m| {
        line += source[prev..m.start()]
            .bytes()
            .filter(|b| *b == b'\n')
            .count();
        prev = m.start();
        let text = m.as_str();
        // Only whitespace may separate the three directives.
        let pending = guard.take();
        if let Some(comment) = text.strip_prefix('{').or_else(|| text.strip_prefix("(*")) {
            let directive = comment
                .split(|c: char| c != '$' && !c.is_ascii_alphabetic())
                .next()
                .unwrap_or_default();
            let close = if text.starts_with('{') { "}" } else { "*)" };
            let body = comment.strip_suffix(close).map(str::trim_end);
            let argument = body
                .and_then(|s| s.strip_prefix(directive))
                .and_then(|s| s.strip_prefix(char::is_whitespace))
                .map(str::trim_start);
            match directive.to_ascii_lowercase().as_str() {
                "$mode" => {
                    if let Some(mode) = argument {
                        if enabled {
                            on_mode(ModeHint::Active(mode));
                        } else if matches!(pending, Some(Guard::IfdefFpc))
                            && mode.eq_ignore_ascii_case("delphi")
                        {
                            guard = Some(Guard::ModeDelphi);
                        }
                    }
                }
                op @ ("$define" | "$undef") if enabled => {
                    if let Some(name) = argument.and_then(directive_symbol) {
                        if op == "$define" {
                            symbols.insert(name);
                        } else {
                            symbols.remove(&name);
                        }
                    }
                }
                op @ ("$ifndef" | "$ifdef" | "$if" | "$ifopt") => {
                    if enabled
                        && directive.eq_ignore_ascii_case("$ifdef")
                        && argument.is_some_and(|s| s.eq_ignore_ascii_case("fpc"))
                    {
                        guard = Some(Guard::IfdefFpc);
                    }
                    let active = enabled
                        && match op {
                            "$if" => argument.is_some_and(|s| defined_condition(s, &symbols)),
                            "$ifopt" => false,
                            _ => {
                                argument
                                    .and_then(directive_symbol)
                                    .is_some_and(|name| symbols.contains(&name))
                                    != (op == "$ifndef")
                            }
                        };
                    conditions.push((enabled, active));
                    enabled = active;
                }
                op @ ("$else" | "$elseif") => {
                    if let Some((parent, taken)) = conditions.last_mut() {
                        enabled = *parent
                            && !*taken
                            && (op == "$else"
                                || argument.is_some_and(|s| defined_condition(s, &symbols)));
                        *taken |= enabled;
                    }
                }
                "$endif" | "$ifend" => {
                    if matches!(pending, Some(Guard::ModeDelphi))
                        && body.is_some_and(|s| s.eq_ignore_ascii_case("$endif"))
                    {
                        on_mode(ModeHint::GuardedDelphi);
                    }
                    if let Some((parent, _)) = conditions.pop() {
                        enabled = parent
                    }
                }
                _ => {}
            }
            return None;
        }
        (enabled && !text.starts_with("//")).then_some(Token {
            text,
            offset: m.start(),
            line,
        })
    })
}

// .pp can be Puppet, and .inc has many unrelated meanings. Require a
// Pascal declaration, rather than a shared keyword and a later semicolon.
pub(crate) fn is_source(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data);
    let ts: Vec<_> = tokens(&text).take(1024).collect();
    let mut rest = ts.as_slice();
    // "type T = Integer;" could also be a Puppet alias. Skip a leading
    // sequence of aliases, but require a positive declaration afterwards.
    if rest.first().is_some_and(|t| t.is("type")) {
        while !starts_declaration(rest) {
            let mut i = usize::from(rest.first().is_some_and(|t| t.is("type")));
            if !rest.get(i).is_some_and(|t| t.ident()) {
                return false;
            }
            declared_name(rest, &mut i);
            if !rest.get(i).is_some_and(|t| t.is("=")) {
                return false;
            }
            let Some(end) = header_end(rest, i) else {
                return false;
            };
            rest = &rest[end + 1..];
        }
        return true;
    }
    starts_declaration(rest)
}

fn starts_declaration(ts: &[Token]) -> bool {
    let at = |i| ts.get(i).copied().unwrap_or_default();
    let head = at(0).text.to_ascii_lowercase();
    if head == "begin" {
        return ts.windows(2).any(|w| w[0].is("end") && w[1].is("."));
    }
    let mut i = match head.as_str() {
        "unit" | "program" | "library" | "package" | "uses" | "var" | "const" | "type"
        | "procedure" | "function" | "constructor" | "destructor" => 1,
        _ => 0,
    };
    if !at(i).ident() {
        return false;
    }
    declared_name(ts, &mut i);
    match head.as_str() {
        "unit" | "library" | "package" => at(i).is(";"),
        "program" => at(i).is(";") || at(i).is("("),
        "uses" => at(i).is(";") || at(i).is(",") || at(i).is("in"),
        "var" => at(i).is(":") || at(i).is(","),
        "const" => at(i).is("=") || at(i).is(":"),
        "procedure" | "function" | "constructor" | "destructor" => {
            // A Pascal function specifies a result type. A Puppet function
            // has a brace-delimited body (often followed by a semicolon).
            if at(i).is("(") {
                let Some(end) = balanced(ts, i, "(", ")") else {
                    return false;
                };
                i = end + 1;
            }
            if head == "function" {
                if !at(i).is(":") || !at(i + 1).ident() {
                    return false;
                }
                i += 1;
                declared_name(ts, &mut i);
                at(i).is(";")
            } else {
                at(i).is(";")
            }
        }
        _ => {
            at(i).is("=")
                && ["class", "interface", "record", "packed"]
                    .iter()
                    .any(|word| at(i + 1).is(word))
        }
    }
}

pub(crate) fn unrelated_include(path: &str, data: &[u8]) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("inc"))
        && !is_source(data)
}

fn balanced(ts: &[Token], start: usize, open: &str, close: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, t) in ts.iter().enumerate().skip(start) {
        if t.is(open) {
            depth += 1;
        }
        if t.is(close) {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

// Generic arguments belong in the signature, not in the owner's identity.
// Only use this in name contexts, since '<' also starts a comparison.
fn declared_name(ts: &[Token], i: &mut usize) -> String {
    let mut name = dotted(ts, i);
    while ts.get(*i).is_some_and(|t| t.is("<")) {
        let Some(end) = balanced(ts, *i, "<", ">") else {
            break;
        };
        *i = end + 1;
        if !ts.get(*i).is_some_and(|t| t.is(".")) || !ts.get(*i + 1).is_some_and(|t| t.ident()) {
            break;
        }
        *i += 1;
        name.push('.');
        name.push_str(&dotted(ts, i));
    }
    name
}

fn type_name_start(ts: &[Token], mut pos: usize) -> Option<usize> {
    if ts[pos].is(">") {
        let mut depth = 1;
        while depth > 0 {
            pos = pos.checked_sub(1)?;
            if ts[pos].is(">") {
                depth += 1;
            }
            if ts[pos].is("<") {
                depth -= 1;
            }
        }
        pos = pos.checked_sub(1)?;
    }
    ts[pos].ident().then_some(pos)
}

fn dotted(ts: &[Token], i: &mut usize) -> String {
    let mut name = String::new();
    while ts.get(*i).is_some_and(|t| t.ident()) {
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(ts[*i].text);
        *i += 1;
        if !ts.get(*i).is_some_and(|t| t.is(".")) || !ts.get(*i + 1).is_some_and(|t| t.ident()) {
            break;
        }
        *i += 1;
    }
    name
}

fn header_end(ts: &[Token], start: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, t) in ts.iter().enumerate().skip(start) {
        match t.text {
            "(" => depth += 1,
            ")" => depth -= 1,
            ";" if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

// Calling conventions and other directives may precede external or
// forward. Only consume recognized directives so a local declaration or
// nested routine cannot determine whether its enclosing routine has a body.
fn routine_directives(ts: &[Token], header: usize) -> Option<(usize, Option<usize>)> {
    let mut end = header;
    while let Some(token) = ts.get(end + 1) {
        match token.text.to_ascii_lowercase().as_str() {
            "external" | "forward" => return Some((header_end(ts, end + 1)?, Some(end + 1))),
            "cdecl" | "stdcall" | "safecall" | "register" | "pascal" | "syscall" | "mwpascal"
            | "winapi" | "export" | "far" | "near" | "noreturn" | "unsafe" | "local"
            | "cppdecl" | "varargs" | "overload" | "reintroduce" | "inline" | "assembler"
            | "static" | "virtual" | "dynamic" | "abstract" | "override" | "final"
            | "deprecated" | "platform" | "experimental" | "library" | "message" => {
                end = header_end(ts, end + 1)?
            }
            _ => break,
        }
    }
    Some((end, None))
}

// Match prototypes to definitions by qualified name and parameter types.
// Parameter names, defaults, casing and whitespace can differ between them.
fn parameter_types(ts: &[Token]) -> Vec<(usize, String)> {
    let mut params = Vec::new();
    if !ts.first().is_some_and(|t| t.is("(")) {
        return params;
    }
    let mut depth = 0;
    let mut start = 1;
    for j in start..ts.len() {
        match ts[j].text {
            "(" => depth += 1,
            ")" if depth > 0 => depth -= 1,
            ";" | ")" if depth == 0 => {
                let group = &ts[start..j];
                if !group.is_empty() {
                    let colon = group.iter().position(|t| t.is(":")).unwrap_or(group.len());
                    let count = 1 + group[..colon].iter().filter(|t| t.is(",")).count();
                    let modifier = group.first().filter(|t| {
                        t.is("var") || t.is("const") || t.is("out") || t.is("constref")
                    });
                    let ty = modifier
                        .into_iter()
                        .chain(group.iter().skip(colon + 1).take_while(|t| !t.is("=")))
                        .map(|t| t.text.to_lowercase())
                        .collect::<Vec<_>>()
                        .join(" ");
                    // A,B: T and A: T; B: T describe the same overload.
                    if let Some((n, _)) = params.last_mut().filter(|(_, prev)| *prev == ty) {
                        *n += count;
                    } else {
                        params.push((count, ty));
                    }
                }
                if ts[j].is(")") {
                    break;
                }
                start = j + 1;
            }
            _ => {}
        }
    }
    params
}

// Class modifiers precede the optional ancestor list. The declaration
// scanner and the resolver must agree on where that list can start.
fn type_prefix_end(ts: &[Token], i: usize) -> usize {
    if ts.get(i).is_some_and(|t| t.is("class"))
        && ts
            .get(i + 1)
            .is_some_and(|t| t.is("abstract") || t.is("sealed"))
    {
        i + 1
    } else {
        i
    }
}

// A base list contains type names, not nested parentheses or declarations.
// Stop at the first invalid delimiter so malformed adjacent headers cannot
// each rescan the rest of the file while counting enclosing blocks.
fn type_header_end(ts: &[Token], i: usize) -> Option<usize> {
    let i = type_prefix_end(ts, i);
    if !ts.get(i + 1).is_some_and(|t| t.is("(")) {
        return Some(i);
    }
    for (j, t) in ts.iter().enumerate().skip(i + 2) {
        if t.is(")") {
            return Some(j);
        }
        if matches!(t.text, "(" | ";" | "=") || t.is("end") {
            break;
        }
    }
    None
}

// Nested type declarations own an end, unlike class methods, class
// references, forward declarations and abbreviated class(Base) aliases.
fn nested_type(ts: &[Token], i: usize) -> bool {
    if i == 0 || !(ts[i - 1].is("=") || (i > 1 && ts[i - 1].is("packed") && ts[i - 2].is("="))) {
        return false;
    }
    if !ts[i].is("class") && !ts[i].is("interface") && !ts[i].is("record") {
        return false;
    }
    type_header_end(ts, i)
        .is_some_and(|end| !ts.get(end + 1).is_some_and(|t| t.is(";") || t.is("of")))
}

fn block_end(ts: &[Token], start: usize) -> Option<usize> {
    // A variant record's case shares the record's end. An executable
    // case statement always owns its own end.
    let executable = ["begin", "asm", "try", "case"]
        .iter()
        .any(|word| ts[start].is(word));
    let mut depth = 1;
    for (i, t) in ts.iter().enumerate().skip(start + 1) {
        if t.is("begin")
            || (executable && t.is("case"))
            || t.is("try")
            || t.is("asm")
            || t.is("record")
            || nested_type(ts, i)
        {
            depth += 1;
        }
        if t.is("end") {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

struct Routine {
    start: usize,
    header: usize,
    kind: String,
    name: String,
}

struct Parser<'a> {
    text: &'a str,
    ts: Vec<Token<'a>>,
    out: Vec<Entity>,
}

impl Parser<'_> {
    fn token(&self, i: usize) -> Token<'_> {
        self.ts.get(i).copied().unwrap_or_default()
    }
    fn push(
        &mut self,
        kind: &str,
        name: String,
        start: usize,
        header: usize,
        end: usize,
        bodyless: bool,
    ) {
        let first = self.ts[start];
        let last = self.ts[end];
        let body = &self.text[first.offset..last.end()];
        let mut entity = Entity {
            kind: kind.into(),
            name,
            bodyless,
            signature: normalize(&self.text[first.offset..self.ts[header].end()]),
            start_line: first.line,
            end_line: last.line,
            source_start_byte: first.offset,
            source_end_byte: last.end(),
            body_hash: hash(&normalize(body)),
            ..Default::default()
        };
        entity.fingerprint = crate::syntax::fingerprint(&entity, body);
        self.out.push(entity);
    }

    fn declarations(&mut self, form: bool) -> Option<()> {
        let ts = &self.ts;
        if form {
            if !(self.token(0).is("object")
                || self.token(0).is("inherited")
                || self.token(0).is("inline"))
                || !self.token(1).ident()
                || !self.token(2).is(":")
                || !self.token(3).ident()
                || !ts.last()?.is("end")
            {
                return None;
            }
            self.push("form", ts[1].text.into(), 0, 3, ts.len() - 1, false);
            return Some(());
        }
        let mut interface = false;
        let mut implementation = None;
        let mut external = HashSet::new();
        let mut params = HashMap::new();
        let mut overloaded = HashSet::new();
        // Keep enclosing routines pending while visiting local declarations.
        // Bound name growth and hashing work on malformed nesting.
        let mut pending = Vec::<Routine>::new();
        let mut owners = Vec::<(String, usize)>::new();
        let mut i = 0;
        while i < self.ts.len() {
            let ts = &self.ts;
            let t = ts[i];
            while owners.last().is_some_and(|(_, end)| i >= *end) {
                owners.pop();
            }
            let keyword = t.text.to_ascii_lowercase();
            match keyword.as_str() {
                "unit" | "program" | "library" | "package" if i == 0 => {
                    let name = dotted(ts, &mut 1);
                    if name.is_empty() {
                        return None;
                    }
                    let header = header_end(ts, i)?;
                    self.push(&keyword, name, i, header, ts.len() - 1, false);
                    i = header + 1;
                    continue;
                }
                "class" | "record" | "interface"
                    if i >= 2
                        && (ts[i - 1].is("=")
                            || (i >= 3 && ts[i - 1].is("packed") && ts[i - 2].is("="))) =>
                {
                    let start =
                        type_name_start(ts, if ts[i - 1].is("packed") { i - 3 } else { i - 2 })?;
                    let mut name = ts[start].text.to_owned();
                    if let Some((parent, _)) = owners.last() {
                        name = format!("{parent}.{name}");
                    } else if let Some(parent) = pending.last() {
                        name = format!("{}.{name}", parent.name);
                    }
                    if self.token(i + 1).is("of") || self.token(i + 1).is(";") {
                        i += 1;
                        continue;
                    }
                    let h = type_header_end(ts, i)?;
                    let end = if self.token(h + 1).is(";") {
                        h + 1
                    } else {
                        block_end(ts, h)?
                    };
                    self.push(&keyword, name.clone(), start, h, end, false);
                    if owners.len() >= 64 {
                        return None;
                    }
                    owners.push((name, end));
                    i = h + 1;
                    continue;
                }
                "interface" => interface = true,
                "implementation" => {
                    interface = false;
                    implementation = Some(t.offset);
                }
                "procedure" | "function" | "constructor" | "destructor"
                    if self.token(i + 1).ident()
                        && !self.token(i + 1).is("of")
                        && (i == 0 || !matches!(ts[i - 1].text, "=" | ":")) =>
                {
                    let mut args = i + 1;
                    let mut name = declared_name(ts, &mut args);
                    let mut kind = keyword;
                    if let Some((parent, _)) = owners.last() {
                        name = format!("{parent}.{name}");
                        kind = "method".into();
                    } else if let Some(parent) = pending.last() {
                        name = format!("{}.{name}", parent.name);
                    } else if name.contains('.') {
                        kind = "method".into();
                    }
                    let h = header_end(ts, args)?;
                    params.insert(t.offset, parameter_types(&ts[args..h]));
                    let (directives_end, terminal) = routine_directives(ts, h)?;
                    if ts[h + 1..=directives_end].iter().any(|t| t.is("overload")) {
                        overloaded.insert(name.to_lowercase());
                    }
                    if terminal.is_some_and(|index| ts[index].is("external")) {
                        external.insert(t.offset);
                    }
                    if interface || !owners.is_empty() || terminal.is_some() {
                        self.push(&kind, name, i, h, directives_end, true);
                    } else {
                        if pending.len() >= 64 {
                            return None;
                        }
                        pending.push(Routine {
                            kind,
                            name,
                            start: i,
                            header: h,
                        });
                    }
                    i = directives_end + 1;
                    continue;
                }
                "begin" | "asm" => {
                    i = block_end(ts, i)?;
                    if let Some(body) = pending.pop() {
                        self.push(&body.kind, body.name, body.start, body.header, i, false);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        // A declaration-only include may end before a separate body.
        for body in pending {
            self.push(
                &body.kind,
                body.name,
                body.start,
                body.header,
                body.header,
                true,
            );
        }
        self.out.sort_by_key(|e| e.source_start_byte);
        // A non-overloaded Delphi body can omit the entire parameter list.
        // Reuse the sole preceding prototype's signature and bindings while
        // retaining the implementation's location, body and identity.
        let mut routines = HashMap::<String, Vec<usize>>::new();
        for (i, e) in self.out.iter().enumerate() {
            if params.contains_key(&e.source_start_byte) {
                routines.entry(e.name.to_lowercase()).or_default().push(i);
            }
        }
        for (name, indices) in routines {
            let [first, second] = indices[..] else {
                continue;
            };
            let (earlier, later) = self.out.split_at_mut(second);
            let prototype = &earlier[first];
            let body = &mut later[0];
            if prototype.bodyless
                && !external.contains(&prototype.source_start_byte)
                && !body.bodyless
                && !overloaded.contains(&name)
                && !params[&prototype.source_start_byte].is_empty()
                && params[&body.source_start_byte].is_empty()
            {
                params.insert(
                    body.source_start_byte,
                    params[&prototype.source_start_byte].clone(),
                );
                body.signature.clone_from(&prototype.signature);
            }
        }
        // External declarations are definitions despite having no local
        // body. Only their own matching prototypes should disappear.
        let key = |e: &Entity| (e.name.to_lowercase(), params.get(&e.source_start_byte));
        let mut public = HashSet::new();
        let mut defs = HashSet::new();
        for e in &mut self.out {
            if let Some(boundary) = implementation {
                if e.source_start_byte < boundary {
                    public.insert(key(e));
                } else {
                    e.local = !public.contains(&key(e));
                }
            }
            if !e.bodyless || external.contains(&e.source_start_byte) {
                defs.insert(key(e));
            }
        }
        self.out.retain(|e| {
            !e.bodyless || external.contains(&e.source_start_byte) || !defs.contains(&key(e))
        });
        Some(())
    }
}

pub(crate) fn parse(path: &str, data: &[u8]) -> Parsed {
    let text = String::from_utf8_lossy(data);
    let form = path
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("dfm") || e.eq_ignore_ascii_case("lfm"));
    let mut parser = Parser {
        text: &text,
        ts: if form && data.starts_with(b"TPF0") {
            vec![]
        } else {
            tokens(&text).collect()
        },
        out: vec![],
    };
    let mut result = Parsed::default();
    if parser.declarations(form).is_none()
        || (parser.out.is_empty()
            && !path.to_ascii_lowercase().ends_with(".inc")
            && !parser.ts.is_empty()
            && !parser.token(0).is("begin"))
    {
        result.failures.push(Diagnostic {
            file_path: path.into(),
            language: "Pascal".into(),
            severity: "warning".into(),
            effect_scope: "file".into(),
            code: "E_PARSE_ERROR".into(),
            effect_on_semantic_completeness: "Pascal declarations or form bindings may be missing"
                .into(),
            detail: if form {
                "expected a text Delphi or Lazarus form"
            } else {
                "incomplete Pascal declaration or block"
            }
            .into(),
            ..Default::default()
        });
    }
    result.entities = parser.out;
    result
}

#[test]
fn pascal_defines_follow_active_branches_in_source_order() {
    let source = r#"{$Define Local_1}
        {$ifndef local_1} inactive {$define leaked} {$undef LOCAL_1}
          {$ifdef Local_1} nested {$endif}
        {$elseif defined(LOCAL_1)} active (*$define second*)
        {$else} alternate {$endif}
        {$ifdef leaked} bad {$endif}
        {$if defined( Second )} another {$ifend}
        {$undef LOCAL_1} {$ifdef local_1} stale {$else} final {$endif}
        // {$define Local_1}
        '{$define Local_1}' {$ifdef Local_1} commented {$endif}
        {$if defined(second) and false} compound {$endif}"#;
    let names = tokens(source)
        .filter(|t| t.ident())
        .map(|t| t.text)
        .collect::<Vec<_>>();
    assert_eq!(names, ["active", "another", "final"]);
    assert!(tokens("{$ifdef second} leaked {$endif}").next().is_none());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pp_preserves_puppet_and_filters_default_branch() {
        for text in [
            "class apache { package { 'httpd': ensure => installed } }",
            "function echo(String $message) { notice($message) }",
        ] {
            assert_eq!(
                crate::inventory::classify_content("a.pp", "Puppet", text.as_bytes()),
                "Puppet"
            );
        }
        let source = br"(* file *)
unit Example;
interface
{$ifdef DEBUG}
procedure Hidden;
{$else}
procedure Visible;
{$endif}
implementation
procedure Visible;
begin
  if Ready then begin WriteLn('It''s end'); end; // end
end;
end.";
        assert_eq!(
            crate::inventory::classify_content("Example.pp", "Puppet", source),
            "Pascal"
        );
        let result = parse("Example.pp", source);
        assert!(result.failures.is_empty(), "{:?}", result.failures);
        assert_eq!(result.entities.len(), 2);
        let s = &result.entities[1];
        assert_eq!(s.name, "Visible");
        assert_eq!((s.start_line, s.end_line), (10, 13));
    }

    #[test]
    fn malformed_files_are_diagnostic() {
        for (path, src) in [
            ("bad.dfm", "TPF0\0binary"),
            ("bad.lfm", "object Missing: TForm"),
            ("bad.pas", "program Broken; begin"),
        ] {
            let result = parse(path, src.as_bytes());
            assert_eq!(result.failures[0].code, "E_PARSE_ERROR");
            assert_eq!(result.failures[0].file_path, path);
        }
    }

    #[test]
    fn only_visible_unambiguous_calls_are_linked() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        let app = r"program App;
            uses A, B;
            procedure Start(worker: TWorker);
            begin
              worker.Run;
              Unknown.Run;
              WriteLn('A.Act()');
              (* A.Act(); *)
              Act;
              A.Act;
              Hidden;
              Callback := @A.Act;
            end;
            begin Start(nil); end.";
        let a = "unit A; interface type TWorker = class procedure Run; end; procedure Act; implementation end.";
        for (path, src) in [
            ("A.pas", a),
            (
                "B.pas",
                "unit B; interface procedure Act; implementation end.",
            ),
            (
                "C.pas",
                "unit C; interface procedure Hidden; implementation end.",
            ),
            ("App.dpr", app),
        ] {
            inv.files.push(File {
                path: path.into(),
                id: path.into(),
                language: "Pascal".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let project = Project::new(&inv);
        let mut calls = vec![];
        project.scan(&inv.files[3], &mut |r| {
            if r.kind == "CALLS" {
                calls.push((r.evidence[0].start_line, r.to_id));
            }
        });
        assert_eq!(
            calls,
            [
                (5, ":Pascal:A.pas:method:TWorker.Run".into()),
                (10, ":Pascal:A.pas:procedure:Act".into()),
                (14, ":Pascal:App.dpr:procedure:Start".into())
            ]
        );
    }
}

#[cfg(test)]
#[path = "../../../pascal/regressions.rs"]
mod regressions;
