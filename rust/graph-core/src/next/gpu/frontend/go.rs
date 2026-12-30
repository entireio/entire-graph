//! The Metal frontend recognizes declaration names and pairs delimiters.
//! Only accept an entire uncomplicated declaration unit. No speculative
//! rows or facts escape a rejected file.
use super::Token;
use crate::model::{hash, normalize, Entity, File, Parsed};
use crate::syntax::go_dispatch::Native;

pub(super) struct Source<'a> {
    pub(super) text: &'a str,
    pub(super) tokens: Vec<Token>,
    starts: Vec<usize>,
}

impl<'a> Source<'a> {
    pub(super) fn new(text: &'a str, tokens: &[Token]) -> Option<Self> {
        if text.contains([
            '\0', '\u{000b}', '\u{000c}', '\u{feff}', '\u{2028}', '\u{2029}',
        ]) {
            return None;
        }
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Some(Self {
            text,
            tokens: tokens
                .iter()
                .copied()
                .filter(|t| !matches!(t.kind, 5 | 6))
                .collect(),
            starts,
        })
    }
    pub(super) fn line(&self, t: Token) -> usize {
        self.starts.partition_point(|&p| p <= t.start as usize)
    }
    pub(super) fn between(&self, a: Token, b: Token) -> &'a str {
        &self.text[a.start as usize..b.end as usize]
    }
    pub(super) fn row(
        &self,
        kind: &str,
        name: &str,
        first: Token,
        last: Token,
        signature: &str,
    ) -> Entity {
        let block = self.between(first, last);
        let mut row = Entity {
            kind: kind.into(),
            name: name.into(),
            name_line: self.line(first),
            start_line: self.line(first),
            end_line: self.line(last),
            signature: normalize(signature),
            body_hash: hash(&normalize(block)),
            source_start_byte: first.start as usize,
            source_end_byte: last.end as usize,
            ..Default::default()
        };
        row.fingerprint = crate::syntax::fingerprint(&row, block);
        row
    }
    pub(super) fn field(&self, owner: &str, first: Token, last: Token, ty: &str) -> Entity {
        let name = first.text(self.text);
        let signature = format!("{name} {ty}");
        let mut row = self.row("field", &format!("{owner}.{name}"), first, last, &signature);
        row.signature = signature;
        row.body_hash = hash(ty);
        row.fingerprint = hash(&normalize(&row.signature));
        row
    }
}

fn identifier(word: &str) -> bool {
    !matches!(
        word,
        "_" | "break"
            | "case"
            | "chan"
            | "const"
            | "continue"
            | "default"
            | "defer"
            | "else"
            | "fallthrough"
            | "for"
            | "func"
            | "go"
            | "goto"
            | "if"
            | "import"
            | "interface"
            | "map"
            | "package"
            | "range"
            | "return"
            | "select"
            | "struct"
            | "switch"
            | "type"
            | "var"
    )
}

fn literal(t: Token, s: &str) -> bool {
    let word = t.text(s);
    match t.kind {
        1 => matches!(word, "true" | "false" | "iota"),
        2 => (word == "0" || !word.starts_with('0')) && word.bytes().all(|b| b.is_ascii_digit()),
        3 => word.starts_with('"') && !word.contains('\\'),
        _ => false,
    }
}

struct Reader<'a> {
    src: Source<'a>,
    i: usize,
    rows: Vec<Entity>,
    facts: Native,
}
impl<'a> Reader<'a> {
    fn peek(&self) -> Option<Token> {
        self.src.tokens.get(self.i).copied()
    }
    fn word(&self) -> Option<&'a str> {
        Some(self.peek()?.text(self.src.text))
    }
    fn take(&mut self) -> Option<Token> {
        let tok = self.peek()?;
        self.i += 1;
        Some(tok)
    }
    fn id(&mut self) -> Option<Token> {
        let tok = self.take()?;
        (tok.kind == 1 && identifier(tok.text(self.src.text))).then_some(tok)
    }
    fn end(&mut self, closing: Option<&str>) -> Option<()> {
        if self.word() == Some(";") {
            self.i += 1;
        } else if let Some(next) = self.peek() {
            let prev = self.src.tokens[self.i - 1];
            if self.word() != closing && self.src.line(next) == self.src.line(prev) {
                return None;
            }
        }
        Some(())
    }
    fn simple_type(&mut self) -> Option<Token> {
        if self.word() == Some("*") {
            self.take()?;
        }
        let head = self.id()?;
        if self.word() == Some(".") {
            let dot = self.take()?;
            if self.src.line(head) != self.src.line(dot) {
                return None;
            }
            self.id()
        } else {
            Some(head)
        }
    }
    fn imports(&mut self) -> Option<()> {
        let src = self.src.text;
        self.take()?;
        let group = self.word()? == "(";
        if group {
            self.take()?;
        }
        let start = self.facts.imports.len();
        while !group || self.word()? != ")" {
            let first = self.take()?;
            let (alias, path) = if first.kind == 3 {
                (None, first)
            } else if (first.kind == 1 && (identifier(first.text(src)) || first.text(src) == "_"))
                || first.text(src) == "."
            {
                (Some(first.text(src).to_owned()), self.take()?)
            } else {
                return None;
            };
            let raw = path.text(src);
            if path.kind != 3
                || !raw.starts_with('"')
                || raw.contains('\\')
                || self.src.line(first) != self.src.line(path)
            {
                return None;
            }
            self.facts
                .imports
                .push((alias, raw[1..raw.len() - 1].to_owned()));
            if !group {
                break;
            }
            self.end(None)?;
        }
        if group {
            self.take()?;
            // Dispatch walks import_spec_list with a LIFO worklist.
            self.facts.imports[start..].reverse();
        }
        self.end(None)
    }
    fn composite_type(&mut self) -> Option<(Token, String)> {
        let src = self.src.text;
        let first = self.peek()?;
        let map = self.word()? == "map";
        if map {
            self.take()?;
            if self.take()?.text(src) != "[" {
                return None;
            }
            self.simple_type()?;
            if self.take()?.text(src) != "]" {
                return None;
            }
        }
        while self.word()? == "[" {
            self.take()?;
            if self.take()?.text(src) != "]" {
                return None;
            }
        }
        let end = self.simple_type()?;
        let raw = self.src.between(first, end);
        if self.src.line(first) != self.src.line(end) || raw.contains('/') {
            return None;
        }
        let ty = if map {
            String::new()
        } else {
            raw.split_whitespace().collect()
        };
        Some((end, ty))
    }
    // Callable bodies with no nested bindings, routes, literal types or
    // selector uses have empty value and call-site plans.
    fn function(&mut self) -> Option<()> {
        let src = self.src.text;
        let first = self.take()?;
        let start = first.start as usize;
        let mut names = Vec::new();
        let receiver = if self.word()? == "(" {
            self.take()?;
            let local = self.id()?.text(src);
            if matches!(local, "self" | "this") {
                return None;
            }
            names.push(local.to_owned());
            if self.word()? == "*" {
                self.facts.pointers.insert(start);
                self.take()?;
            }
            let ty = self.id()?.text(src);
            if self.take()?.text(src) != ")" {
                return None;
            }
            Some(ty)
        } else {
            None
        };
        let id = self.id()?;
        if id.tag != 1 || self.take()?.text(src) != "(" {
            return None;
        }
        let mut types = Vec::new();
        while self.word()? != ")" {
            let name = self.id()?.text(src);
            if matches!(name, "self" | "this") {
                return None;
            }
            names.push(name.to_owned());
            let ty = self.peek()?;
            let end = self.simple_type()?;
            types.push(self.src.between(ty, end));
            match self.word()? {
                "," => {
                    self.take()?;
                }
                ")" => break,
                _ => return None,
            }
        }
        self.take()?;
        let mut result = "";
        if self.word()? != "{" {
            let ty = self.peek()?;
            let (end, dispatch) = self.composite_type()?;
            result = self.src.between(ty, end);
            self.facts.results.insert(start, dispatch);
        }
        let open = self.take()?;
        let signature = &src[start..open.start as usize];
        if open.text(src) != "{" || open.mate == u32::MAX || signature.contains(['/', '\n']) {
            return None;
        }
        if self.word()? == "return" {
            let ret = self.take()?;
            if !matches!(self.word()?, ";" | "}") {
                let value = self.take()?;
                if (!literal(value, src) && value.text(src) != "nil")
                    || self.src.line(ret) != self.src.line(value)
                {
                    return None;
                }
            }
            self.end(Some("}"))?;
        }
        let close = self.take()?;
        if close.text(src) != "}" {
            return None;
        }
        // The tree reader reserves a selector plan whenever the raw body
        // contains a period, including punctuation in strings and comments.
        if self.src.between(open, close).contains('.') {
            self.facts.empty_plans.insert(start);
        }
        let name = id.text(src);
        let (kind, label) = match receiver {
            Some(ty) => ("method", format!("{ty}.{name}")),
            None => ("function", name.to_owned()),
        };
        let mut row = self.src.row(kind, &label, first, close, signature);
        row.parameter_names = Some(names);
        row.signature_types = Some(Box::new((types.join(", "), result.into())));
        self.rows.push(row);
        self.end(None)
    }
    fn declaration(&mut self, kind: &str, group: bool, repeat: bool) -> Option<()> {
        let src = self.src.text;
        let first = self.id()?;
        let name = first.text(src);
        let tag = match (kind, group) {
            (_, true) => 6,
            ("type", false) => 2,
            _ => 3,
        };
        if first.tag != tag {
            return None;
        }
        let mut fields = Vec::new();
        let mut header = None;
        let last = if kind == "const"
            && repeat
            && (self.word() == Some(";") || self.src.line(self.peek()?) != self.src.line(first))
        {
            first
        } else if kind == "const" {
            if self.word() != Some("=") {
                self.id()?;
            }
            if self.take()?.text(src) != "=" {
                return None;
            }
            let value = self.take()?;
            if !literal(value, src) {
                return None;
            }
            value
        } else if self.word() == Some("struct") {
            self.take()?;
            let open = self.take()?;
            if open.text(src) != "{" {
                return None;
            }
            header = Some(open);
            let mut members = Vec::new();
            while self.word() != Some("}") {
                let field = self.id()?;
                if !group && field.tag != 6 {
                    return None;
                }
                let embedded = self.word() == Some(".");
                let ty = if embedded {
                    self.i -= 1;
                    field
                } else {
                    self.peek()?
                };
                let (end, resolved) = self.composite_type()?;
                let ty_text = self.src.between(ty, end);
                if self.src.line(field) != self.src.line(end) || ty_text.contains('/') {
                    return None;
                }
                let mut last = end;
                if self.peek()?.kind == 3 {
                    last = self.take()?;
                    let tag = last.text(src);
                    if self.src.line(end) != self.src.line(last)
                        || !tag.starts_with('`')
                        || tag.contains('\n')
                    {
                        return None;
                    }
                }
                let name_token = if embedded { end } else { field };
                members.push((name_token.text(src).to_owned(), resolved, embedded));
                if !embedded {
                    fields.push(self.src.field(name, field, last, ty_text));
                }
                self.end(Some("}"))?;
            }
            self.facts.structs.insert(first.start as usize, members);
            let close = self.take()?;
            if open.mate == u32::MAX || close.mate == u32::MAX {
                return None;
            }
            close
        } else {
            let (last, ty) = self.composite_type()?;
            if let Some(element) = ty.strip_prefix("[]") {
                self.facts
                    .slices
                    .insert(first.start as usize, element.into());
            }
            last
        };
        let header_end = header.unwrap_or(last);
        if self.src.line(first) != self.src.line(header_end) {
            return None;
        }
        let entity_kind = if kind == "const" { "variable" } else { "type" };
        self.rows.push(self.src.row(
            entity_kind,
            name,
            first,
            last,
            self.src.between(first, last),
        ));
        self.rows.extend(fields);
        Some(())
    }
}

pub(in crate::next) fn parse(
    file: &mut File,
    tokens: &[Token],
    _full: bool,
) -> Option<(Parsed, Native)> {
    let src = std::str::from_utf8(&file.content).ok()?;
    let mut r = Reader {
        src: Source::new(src, tokens)?,
        i: 0,
        rows: Vec::new(),
        facts: Native::default(),
    };
    let keyword = r.take()?;
    let name = r.id()?;
    if keyword.text(src) != "package"
        || name.tag != 4
        || r.src.line(keyword) != r.src.line(name)
        || crate::syntax::registrations::go_package_key(file).1 != name.text(src)
    {
        return None;
    }
    r.end(None)?;
    while r.word() == Some("import") {
        r.imports()?;
    }
    while let Some(word) = r.word() {
        if word == "func" {
            r.function()?;
            continue;
        }
        if !matches!(word, "type" | "const") {
            return None;
        }
        r.take()?;
        if r.word() == Some("(") {
            r.take()?;
            let mut repeat = false;
            while r.word() != Some(")") {
                r.declaration(word, true, repeat)?;
                repeat = true;
                // A missing final separator produces a MISSING node in
                // the pinned Go grammar, even immediately before ')'.
                r.end(None)?;
            }
            r.take()?;
        } else {
            r.declaration(word, false, false)?;
        }
        r.end(None)?;
    }
    r.rows.sort_by(|a, b| {
        a.start_line
            .cmp(&b.start_line)
            .then_with(|| a.name.cmp(&b.name))
    });
    Some((
        Parsed {
            entities: r.rows,
            call_exclusions: crate::syntax::call_sites::Exclusions::GoWithoutRoutes(Box::default()),
            ..Default::default()
        },
        r.facts,
    ))
}

pub(in crate::next) fn finish(file: &mut File, full: bool, facts: Native) {
    file.facts.get_or_insert_with(Default::default).values = Vec::new().into();
    crate::syntax::go_dispatch::Projection::native_declarations(file, full, facts);
}

#[test]
fn go_native_declarations_match_cpu() {
    if !crate::next::gpu::available() {
        return;
    }
    for source in [
        "package api\nconst (\n Enabled = true\n Answer int = 42\n)\ntype Id string\n",
        "package api\ntype Config struct {\n Name string `json:\"name\"`\n Next *Config\n}\n",
        "// License\npackage api\n",
        "package api\nconst (\n A int = iota\n B\n C\n)\n",
        "package api\nimport (\n meta \"example/meta\"\n \"strings\"\n)\ntype A struct {\n meta.Info\n Items []meta.Link\n Tags map[string]string\n}\ntype Values []string\n",
        "package api\nfunc Done() {}\nfunc Version() string { return \"1.0\" }\nfunc (a *A) Read() string { return \"ok\" }\nfunc Count(input *Config) int { return 2 }\n",
    ] {
        let mut file = File {
            language: "Go".into(),
            path: "api.go".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        };
        let tokens = super::test_tokens(&file).expect(source);
        let (actual, facts) = parse(&mut file, &tokens, true).expect(source);
        let (_, backend) = crate::syntax::families::lookup("Go").unwrap();
        let (expected, _) = backend.declarations(&mut file, true, true, None);
        assert!(
            expected.failures.is_empty(),
            "{source}: {:?}",
            expected.failures
        );
        assert_eq!(
            serde_json::to_value(&actual.entities).unwrap(),
            serde_json::to_value(expected.entities).unwrap(),
            "{source}"
        );
        let (found, expected) = projected_facts(&mut file, actual, facts);
        assert_eq!(found,expected,"{source}");
    }
}

#[cfg(test)]
pub(super) fn projected_facts(
    file: &mut File,
    parsed: Parsed,
    facts: Native,
) -> (serde_json::Value, serde_json::Value) {
    use crate::syntax::go_dispatch::{Dispatch, Projection};
    crate::apply_declarations("native-go", false, file, (parsed, None));
    finish(file, true, facts);
    let found = Projection::get(file).unwrap().take(&[]).unwrap();
    let mut expected = Dispatch::default();
    expected.scan(file, &[], true);
    let ordered = |facts: &Dispatch| {
        let mut result = serde_json::to_value(facts).unwrap();
        for key in ["package_types", "pointers"] {
            result[key]
                .as_array_mut()
                .unwrap()
                .sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
        result
    };
    (ordered(&found), ordered(&expected))
}

#[test]
fn go_invalid_and_unsupported_declarations_fall_back() {
    if !crate::next::gpu::available() {
        return;
    }
    for source in [
        "package api\nconst X = 1 const Y = 2\n",
        "package api\nconst X = 09\n",
        "package api\nconst (X = 1)\n",
        "package api\ntype (T string)\n",
        "package api\ntype T struct { broken }\n",
        "package api\nconst X = 42\nfunc f() { g() }\n",
        "package api\nfunc f() { return obj.id }\n",
        "package api\nconst (\n Missing\n)\n",
        "package api\nimport (\n mod\n \"example.org/path\"\n)\n",
        "package api\nfunc (x *T) F() { if ok { return } }\n",
    ] {
        let mut file = File {
            language: "Go".into(),
            path: "bad.go".into(),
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
