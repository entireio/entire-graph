//! Type and value edges that no callable signature carries. The type of a
//! field relates the type that holds it; an annotation, attribute or
//! decorator relates the declaration it marks; a class literal, a PHP type
//! operator or a C# type argument relates the code that names it; and a read
//! of a constant relates the reader to the constant. Every target resolves
//! the way a signature type does, so a name that is unresolved or ambiguous
//! produces no edge.
use super::signature::{self, likely_type, Generics};
use super::*;

pub(super) fn resolve<'a>(
    inv: &'a Inventory,
    modules: &modules::Modules<'a>,
    all: &ByName<'a>,
    emit: &mut dyn FnMut(Relation),
) {
    let constants = constants(inv);
    // Java annotation types are no target of calls or signatures, so only
    // annotation lookups see them.
    let mut annotated = None;
    for f in &inv.files {
        for s in f.symbols.iter().filter(|s| s.kind == "annotation") {
            annotated
                .get_or_insert_with(|| all.clone())
                .entry(s.name.as_str())
                .or_insert_with(Vec::new)
                .push(s);
        }
    }
    let annotations = annotated.as_ref().unwrap_or(all);
    let mut files: Vec<_> = inv
        .files
        .iter()
        .filter(|f| supported(&f.language))
        .collect();
    files.sort_unstable_by_key(|f| &f.path);
    for f in files {
        Pass::new(f, modules, all, annotations, &constants).run(emit);
    }
}

fn supported(language: &str) -> bool {
    matches!(
        language,
        "C#" | "C++"
            | "Dart"
            | "Go"
            | "Groovy"
            | "Java"
            | "JavaScript"
            | "Kotlin"
            | "PHP"
            | "Python"
            | "Rust"
            | "Scala"
            | "Swift"
            | "TypeScript"
            | "Vue"
    )
}

// Constants by name: top-level `const` declarations in Go, JavaScript and
// TypeScript, `static final` Java fields, `const` and `static readonly` C#
// fields, and PHP class constants.
fn constants(inv: &Inventory) -> ByName<'_> {
    let mut result = ByName::new();
    for f in &inv.files {
        let mut keywords = None;
        for s in &f.symbols {
            if constant(f, s, &mut keywords) {
                result.entry(s.name.as_str()).or_default().push(s);
            }
        }
    }
    result
}

fn constant(f: &File, s: &Symbol, keywords: &mut Option<Vec<(usize, bool)>>) -> bool {
    if !matches!(s.kind.as_str(), "variable" | "field" | "constant") || s.language != f.language {
        return false;
    }
    let top = s.container_id.is_empty();
    let Some(prefix) = declaration_prefix(f, s) else {
        return false;
    };
    let has = |word: &str| {
        prefix
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|w| w == word)
    };
    match f.language.as_str() {
        "Go" => top && go_const(f, s, keywords),
        "JavaScript" | "TypeScript" | "Vue" => top && has("const"),
        "Java" => s.kind == "field" && has("static") && has("final"),
        "C#" => s.kind == "field" && (has("const") || has("static") && has("readonly")),
        "PHP" => !top && has("const"),
        _ => false,
    }
}

// The declaration text from the start of the line that holds the symbol up
// to its name, which carries the modifiers of a field or a binding.
fn declaration_prefix<'f>(f: &'f File, s: &Symbol) -> Option<&'f str> {
    let content = f.content.get(..s.source_end_byte)?;
    let start = s.source_start_byte.min(content.len());
    let line = content[..start]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let name = s.name.as_bytes();
    let at = content[start..]
        .windows(name.len().max(1))
        .position(|w| w == name)?;
    std::str::from_utf8(&content[line..start + at]).ok()
}

// A Go value is a constant when the nearest `const` or `var` keyword that
// opens a declaration before it is `const`. The file's keywords are found
// once, as (offset, is const).
fn go_const(f: &File, s: &Symbol, keywords: &mut Option<Vec<(usize, bool)>>) -> bool {
    let keywords = keywords.get_or_insert_with(|| {
        let text = String::from_utf8_lossy(&f.content);
        re!(r"(?m)^[ \t]*(const|var)\b")
            .captures_iter(&text)
            .map(|c| (c.get(1).unwrap().start(), &c[1] == "const"))
            .collect()
    });
    let before = keywords.partition_point(|&(at, _)| at < s.source_start_byte);
    before > 0 && keywords[before - 1].1
}

struct Pass<'p, 'a> {
    f: &'a File,
    modules: &'p modules::Modules<'a>,
    all: &'p ByName<'a>,
    annotations: &'p ByName<'a>,
    constants: &'p ByName<'a>,
    text: std::borrow::Cow<'a, str>,
    masked: String,
    lines: Vec<usize>,
    bindings: Option<imports::Bindings<'a>>,
    generics: Generics<'a>,
    by_id: HashMap<&'a str, &'a Symbol>,
    // The file's callable ranges, sorted by start (see callable_spans).
    callables: Vec<(usize, usize)>,
}

impl<'p, 'a> Pass<'p, 'a> {
    fn new(
        f: &'a File,
        modules: &'p modules::Modules<'a>,
        all: &'p ByName<'a>,
        annotations: &'p ByName<'a>,
        constants: &'p ByName<'a>,
    ) -> Self {
        let text = edge_source(f);
        let masked = mask(&f.language, &f.path, &text);
        let mut lines = vec![0];
        lines.extend(
            text.bytes()
                .enumerate()
                .filter(|p| p.1 == b'\n')
                .map(|p| p.0 + 1),
        );
        Self {
            f,
            modules,
            all,
            annotations,
            constants,
            text,
            masked,
            lines,
            bindings: None,
            generics: Generics::Unknown,
            by_id: f.symbols.iter().map(|s| (s.id.as_str(), s)).collect(),
            callables: callable_spans(f),
        }
    }

    fn line(&self, at: usize) -> usize {
        self.lines.partition_point(|&start| start <= at)
    }

    fn bindings(&mut self) -> &imports::Bindings<'a> {
        if self.bindings.is_none() {
            let mut bindings = imports::scan(self.f, &self.text, self.modules, &mut |_| {});
            if self.f.language == "Python" {
                bindings.retain(|_, binding| binding.python_top_level);
            }
            self.bindings = Some(bindings);
        }
        self.bindings.as_ref().unwrap()
    }

    fn run(mut self, emit: &mut dyn FnMut(Relation)) {
        let f = self.f;
        for s in &f.symbols {
            if s.language != f.language {
                continue;
            }
            if matches!(s.kind.as_str(), "field" | "property") {
                if let Some(holder) = self.by_id.get(s.container_id.as_str()).copied() {
                    if is_type(holder) {
                        self.field(holder, s, emit);
                    }
                }
            }
            if is_type(s) {
                self.members(s, emit);
                self.header(s, emit);
            }
            if is_type(s)
                || matches!(
                    s.kind.as_str(),
                    "function" | "method" | "constructor" | "field" | "property" | "annotation"
                )
            {
                self.annotations(s, emit);
            }
        }
        self.bodies(emit);
    }

    // Resolve `spelling` named at byte `at` by `from` and emit `kind`.
    #[allow(clippy::too_many_arguments)]
    fn link(
        &mut self,
        from: &'a Symbol,
        spelling: &str,
        at: usize,
        kind: &'static str,
        reason: &str,
        accept: Accept,
        emit: &mut dyn FnMut(Relation),
    ) -> bool {
        let Some((to, res)) = self.target(from, spelling, at, accept) else {
            return false;
        };
        if to.id == from.id {
            return false;
        }
        let kind = if kind == "USES_TYPE" && matches!(to.kind.as_str(), "function" | "method") {
            "CALLS"
        } else {
            kind
        };
        emit(self.relation(from, to, res, kind, reason, at, spelling));
        true
    }

    fn target(
        &mut self,
        from: &Symbol,
        spelling: &str,
        at: usize,
        accept: Accept,
    ) -> Option<(&'a Symbol, &'static str)> {
        let php = self.f.language == "PHP";
        let spelling = spelling.trim();
        let leaf = spelling
            .rsplit(['.', ':', '\\'])
            .next()
            .unwrap_or(spelling)
            .trim();
        if leaf.is_empty() || !likely_type(leaf) && accept != Accept::Decorators {
            return None;
        }
        if leaf == spelling && signature::parameter_at(self.f, at, leaf, &mut self.generics) {
            return None;
        }
        let all = if accept == Accept::Annotations {
            self.annotations
        } else {
            self.all
        };
        let ok: fn(&Symbol) -> bool = match accept {
            Accept::Types => is_type,
            Accept::Decorators => decorator,
            Accept::Annotations => annotation,
        };
        let qualified: Option<Vec<&str>> = if php && spelling.contains('\\') {
            Some(vec![spelling])
        } else if let Some((root, _)) = spelling.split_once(['.', ':']) {
            // A path through an import binding names that module's member.
            // Any other path is left alone: a fully qualified name may
            // denote a type outside the repository with the same leaf.
            let root = root.trim();
            let path = self.f.path.clone();
            let js_file = js(&self.f.language);
            let binding = self.bindings().get(root)?;
            // A JavaScript or TypeScript namespace import, `dec.Log`, names
            // the member of that module itself.
            if js_file && (binding.module || binding.js_namespace) {
                if binding.external_package() {
                    return None;
                }
                return unique(all.get(leaf)?.iter().copied().filter(|to| {
                    ok(to)
                        && signature::compatible(from, to)
                        && to.id != from.id
                        && to.file_path != path
                        && binding.matches_call(&path, &to.file_path)
                }))
                .map(|to| (to, "import_resolved"));
            }
            Some(vec![root])
        } else {
            None
        };
        let (f, modules) = (self.f, self.modules);
        let bindings = self.bindings();
        signature::select(
            from,
            f,
            modules,
            leaf,
            all,
            bindings,
            None,
            qualified.as_deref(),
            false,
            ok,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn relation(
        &self,
        from: &Symbol,
        to: &Symbol,
        res: &str,
        kind: &str,
        reason: &str,
        at: usize,
        spelling: &str,
    ) -> Relation {
        let confidence = if matches!(res, "exact" | "import_resolved") {
            0.85
        } else {
            0.75
        };
        let scope = if res == "exact" { "file" } else { "module" };
        let mut r = resolved_call(from, to, confidence, reason, scope, res);
        r.kind = kind.into();
        let line = self.line(at);
        r.evidence.push(Evidence::new(
            "identifier",
            &self.f.path,
            line,
            line,
            spelling.trim(),
        ));
        r
    }

    // A field's declared type relates the type that holds the field.
    fn field(&mut self, holder: &'a Symbol, s: &'a Symbol, emit: &mut dyn FnMut(Relation)) {
        let sig = s.signature.trim();
        let ty = match s.language.as_str() {
            "JavaScript" | "TypeScript" => sig.split_once(':').map(|p| p.1),
            // Go struct tags are string data, not types.
            "Go" => sig
                .split_once(char::is_whitespace)
                .map(|p| p.1.split('`').next().unwrap()),
            _ => sig.split_once(char::is_whitespace).map(|p| p.1),
        };
        let Some(ty) = ty else {
            return;
        };
        let at = name_offset(self.f, s);
        // A Go qualifier always names an imported package, so `other.Customer`
        // resolves through that import, never to a local Customer.
        let names = if s.language == "Go" {
            type_paths(ty)
        } else {
            type_names(ty)
        };
        for name in names {
            self.hold(holder, s, name, at, emit);
        }
    }

    // Relates `holder` to the type `spelling` names in a member of it,
    // resolved from `scope`, which is never the holder itself: the holder
    // stays a candidate, so a field of its own type, `static Mixer
    // Instance`, finds it and relates nothing rather than another Mixer.
    fn hold(
        &mut self,
        holder: &'a Symbol,
        scope: &Symbol,
        spelling: &str,
        at: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some((to, res)) = self.target(scope, spelling, at, Accept::Types) else {
            return;
        };
        if to.id != holder.id {
            let reason = "field type of the holding type";
            emit(self.relation(holder, to, res, "USES_TYPE", reason, at, spelling));
        }
    }

    // Members that are not symbols: PHP typed and promoted properties,
    // Python class-body annotations, Dart and Scala fields, Scala class
    // parameters, and the payloads of Rust tuple structs, Rust enum variants
    // and Swift enum cases.
    fn members(&mut self, s: &'a Symbol, emit: &mut dyn FnMut(Relation)) {
        let (start, end) = (
            s.source_start_byte,
            s.source_end_byte.min(self.masked.len()),
        );
        if start >= end
            || !self.masked.is_char_boundary(start)
            || !self.masked.is_char_boundary(end)
        {
            return;
        }
        let mut found: Vec<(usize, usize)> = Vec::new();
        let masked = &self.masked[start..end];
        match self.f.language.as_str() {
            "PHP" => {
                let depth = depths(masked);
                for c in re!(r"(?:\b(?:public|private|protected|var|readonly|static)\s+)+(\??\\?[A-Za-z_][\w\\]*(?:\s*[|&]\s*\??\\?[A-Za-z_][\w\\]*)*)\s+(?:&\s*)?(?:\.\.\.\s*)?\$[A-Za-z_]").captures_iter(masked) {
                    let m = c.get(1).unwrap();
                    if depth[m.start()] == 1 {
                        found.push((start + m.start(), start + m.end()));
                    }
                }
            }
            "Python" => {
                let Some(header) = masked.find(':') else {
                    return;
                };
                let mut indent = None;
                let mut offset = 0;
                for line in masked[header + 1..].split_inclusive('\n') {
                    let at = start + header + 1 + offset;
                    offset += line.len();
                    let body = line.trim_start();
                    if body.trim().is_empty() {
                        continue;
                    }
                    let width = line.len() - body.len();
                    let Some(level) = indent else {
                        indent = Some(width);
                        if width == 0 {
                            break;
                        }
                        self.python_member(line, at, &mut found);
                        continue;
                    };
                    if width == level {
                        self.python_member(line, at, &mut found);
                    }
                }
            }
            "Dart" => {
                let depth = depths(masked);
                for c in re!(r"(?m)^[ \t]*(?:(?:static|final|late|const|covariant|external)\s+)*([A-Za-z_][\w.]*(?:<[\w\s<>,.?]*>)?\??)\s+[A-Za-z_]\w*\s*(?:=[^;{}]*)?;").captures_iter(masked) {
                    let m = c.get(1).unwrap();
                    if depth[m.start()] == 1 && !matches!(m.as_str(), "var" | "dynamic" | "return") {
                        found.push((start + m.start(), start + m.end()));
                    }
                }
            }
            "Scala" => {
                let depth = depths(masked);
                for c in re!(r"(?m)^[ \t]*(?:(?:private|protected|override|lazy|final|implicit)(?:\[\w+\])?\s+)*(?:val|var)\s+[A-Za-z_]\w*\s*:\s*([^=\n]+)").captures_iter(masked) {
                    let m = c.get(1).unwrap();
                    if depth[m.start()] == 1 {
                        found.push((start + m.start(), start + m.end()));
                    }
                }
                // Class parameters: every case class parameter is a field,
                // otherwise only a `val` or `var` one.
                let case = re!(r"\bcase\s+class\b").is_match(&s.signature);
                if let Some(open) = after_name(masked, &s.name).and_then(|i| {
                    let rest = &masked[i..];
                    let skip = if rest.trim_start().starts_with('[') {
                        rest.find('[').and_then(|o| balanced(rest, o, b'[', b']'))? + 1
                    } else {
                        0
                    };
                    let p = rest[skip..].find(|c: char| !c.is_whitespace())?;
                    (rest[skip + p..].starts_with('(')).then_some(i + skip + p)
                }) {
                    if let Some(close) = balanced(masked, open, b'(', b')') {
                        for (from, to) in split_top(masked, open + 1, close) {
                            let param = &masked[from..to];
                            if let Some(c) = re!(r"^\s*(?:(?:private|protected|override|implicit)\s+)*(val|var)?\s*[A-Za-z_]\w*\s*:\s*(.+?)\s*(?:=.*)?$").captures(param) {
                                if case || c.get(1).is_some() {
                                    let m = c.get(2).unwrap();
                                    found.push((start + from + m.start(), start + from + m.end()));
                                }
                            }
                        }
                    }
                }
            }
            "Rust" => {
                let Some(name) = after_name(masked, &s.name) else {
                    return;
                };
                let body = &masked[name..];
                let body = match s.kind.as_str() {
                    "struct" => {
                        // A tuple struct lists its element types in parentheses.
                        let skip = if body.trim_start().starts_with('<') {
                            body.find('<')
                                .and_then(|o| balanced(body, o, b'<', b'>'))
                                .map_or(0, |e| e + 1)
                        } else {
                            0
                        };
                        let p = body[skip..].find(|c: char| !c.is_whitespace()).unwrap_or(0);
                        if !body[skip + p..].starts_with('(') {
                            return;
                        }
                        let open = name + skip + p;
                        if let Some(close) = balanced(masked, open, b'(', b')') {
                            found.push((start + open + 1, start + close));
                        }
                        ""
                    }
                    "enum" => body,
                    _ => return,
                };
                let Some(close) = body
                    .find('{')
                    .map(|open| name + open)
                    .and_then(|open| Some((open, balanced(masked, open, b'{', b'}')?)))
                else {
                    return self.payloads(s, found, emit);
                };
                let (open, close) = close;
                // Each variant payload, outside attributes.
                let bytes = masked.as_bytes();
                let mut i = open + 1;
                while i < close {
                    match bytes[i] {
                        b'#' if bytes.get(i + 1) == Some(&b'[') => {
                            i = balanced(masked, i + 1, b'[', b']').unwrap_or(close);
                        }
                        b'(' | b'{' => {
                            let (o, c) = if bytes[i] == b'(' {
                                (b'(', b')')
                            } else {
                                (b'{', b'}')
                            };
                            let end = balanced(masked, i, o, c).unwrap_or(close);
                            found.push((start + i + 1, start + end));
                            i = end;
                        }
                        b'=' => {
                            // An explicit discriminant is a value.
                            i = masked[i..close].find(',').map_or(close, |o| i + o);
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
            "Swift" if s.kind == "enum" => {
                let Some(open) = masked.find('{') else {
                    return;
                };
                let Some(close) = balanced(masked, open, b'{', b'}') else {
                    return;
                };
                let depth = depths(masked);
                for m in re!(r"\bcase\b").find_iter(&masked[open..close]) {
                    let at = open + m.start();
                    if depth[at] != 1 {
                        continue;
                    }
                    let line_end = masked[at..close].find('\n').map_or(close, |o| at + o);
                    let mut i = at;
                    while let Some(o) = masked[i..line_end].find('(') {
                        let p = i + o;
                        let Some(e) = balanced(masked, p, b'(', b')') else {
                            break;
                        };
                        found.push((start + p + 1, start + e));
                        i = e.min(line_end);
                    }
                }
            }
            _ => return,
        }
        self.payloads(s, found, emit);
    }

    // Relate `s` to the types in each span of member declarations.
    fn payloads(
        &mut self,
        s: &'a Symbol,
        found: Vec<(usize, usize)>,
        emit: &mut dyn FnMut(Relation),
    ) {
        for (from, to) in found {
            // A span can end beside masked text, which is not always on a
            // character boundary of the source.
            let Some(text) = self.text.get(from..to).map(str::to_owned) else {
                continue;
            };
            // Drop labels: `size: Dim`, `name: String`.
            let text =
                re!(r"\b[A-Za-z_]\w*\s*:(?::)?").replace_all(&text, |c: &regex::Captures| {
                    if c[0].ends_with("::") {
                        c[0].to_owned()
                    } else {
                        " ".repeat(c[0].len())
                    }
                });
            let text = text.trim_matches(|c: char| c == '"' || c == '\'' || c.is_whitespace());
            // A member that is no symbol resolves from a copy of the holder
            // without its identity, which keeps the holder a candidate.
            let scope = Symbol {
                id: String::new(),
                ..s.clone()
            };
            for name in type_names(text) {
                self.hold(s, &scope, name, from, emit);
            }
        }
    }

    fn python_member(&self, line: &str, at: usize, found: &mut Vec<(usize, usize)>) {
        let Some(c) = re!(r"^[ \t]*([A-Za-z_]\w*)[ \t]*:").captures(line) else {
            return;
        };
        if matches!(
            &c[1],
            "else"
                | "try"
                | "finally"
                | "except"
                | "lambda"
                | "match"
                | "case"
                | "if"
                | "elif"
                | "while"
                | "for"
                | "with"
                | "def"
                | "class"
        ) {
            return;
        }
        // The annotation runs to a default value or the end of the line. A
        // string annotation is masked, so read it from the source, and stop
        // at a comment, which is masked too.
        let from = c.get(0).unwrap().end();
        let end = line[from..]
            .find(['=', '\r', '\n'])
            .map_or(line.len(), |i| from + i);
        let original = &self.text.as_bytes()[at + from..at + end];
        let cut = (0..original.len())
            .find(|&i| original[i] == b'#' && line.as_bytes()[from + i] == b' ')
            .unwrap_or(original.len());
        let Some(annotation) = self.text.get(at + from..at + from + cut) else {
            return;
        };
        let trimmed = annotation.trim_end();
        let lead = trimmed.len() - trimmed.trim_start().len();
        if !trimmed.trim().is_empty() {
            found.push((at + from + lead, at + from + trimmed.len()));
        }
    }

    // Type arguments in a type's header, after its name and its own type
    // parameters: `class Tests : IClassFixture<App>`.
    fn header(&mut self, s: &'a Symbol, emit: &mut dyn FnMut(Relation)) {
        let (open, close) = match self.f.language.as_str() {
            "C#" | "C++" | "Dart" | "Groovy" | "Java" | "Kotlin" | "Swift" | "TypeScript" => {
                (b'<', b'>')
            }
            "Scala" => (b'[', b']'),
            _ => return,
        };
        let sig = s.signature.as_str();
        let Some(mut i) = after_name(sig, &s.name) else {
            return;
        };
        let at = name_offset(self.f, s);
        let rest = sig[i..].trim_start();
        if rest.as_bytes().first() == Some(&open) {
            i = sig.len() - rest.len();
            match balanced(sig, i, open, close) {
                Some(end) => i = end + 1,
                None => return,
            }
        }
        while let Some(o) = sig[i..].find(open as char) {
            let begin = i + o;
            let Some(end) = balanced(sig, begin, open, close) else {
                return;
            };
            let args = &sig[begin + 1..end];
            for name in type_names(args) {
                if !signature::type_parameter(self.f, s, args, name, true, &mut self.generics) {
                    self.link(
                        s,
                        name,
                        at,
                        "USES_TYPE",
                        "type argument in the declaration header",
                        Accept::Types,
                        emit,
                    );
                }
            }
            i = end + 1;
        }
    }

    // Annotations, attributes and decorators written before a declaration.
    fn annotations(&mut self, s: &'a Symbol, emit: &mut dyn FnMut(Relation)) {
        let lang = self.f.language.as_str();
        let accept = match lang {
            "Python" | "TypeScript" | "JavaScript" => Accept::Decorators,
            "Groovy" | "Java" | "Kotlin" | "Scala" => Accept::Annotations,
            "C#" | "Dart" | "PHP" => Accept::Types,
            _ => return,
        };
        let Some((from, to)) = self.decoration(s) else {
            return;
        };
        let region = self.masked[from..to].to_owned();
        let mut names: Vec<(usize, String)> = Vec::new();
        match lang {
            "C#" => {
                for c in re!(r"\[\s*(?:[A-Za-z]+\s*:\s*)?([^\[\]]*)\]").captures_iter(&region) {
                    let m = c.get(1).unwrap();
                    for (a, _) in split_top(&region, m.start(), m.end()) {
                        if let Some(n) =
                            re!(r"^\s*((?:global::)?[A-Za-z_][\w.]*)").captures(&region[a..])
                        {
                            let n = n.get(1).unwrap();
                            names.push((
                                from + a + n.start(),
                                n.as_str().trim_start_matches("global::").into(),
                            ));
                        }
                    }
                }
            }
            "PHP" => {
                for c in re!(r"#\[([^\[\]]*)\]").captures_iter(&region) {
                    let m = c.get(1).unwrap();
                    for (a, _) in split_top(&region, m.start(), m.end()) {
                        if let Some(n) = re!(r"^\s*(\\?[A-Za-z_][\w\\]*)").captures(&region[a..]) {
                            let n = n.get(1).unwrap();
                            names.push((from + a + n.start(), n.as_str().into()));
                        }
                    }
                }
            }
            _ => {
                for c in re!(r"@(?:[a-z]+:)?([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)")
                    .captures_iter(&region)
                {
                    let n = c.get(1).unwrap();
                    if lang == "Java" && n.as_str() == "interface" {
                        continue;
                    }
                    // A Python decorator factory is called by the module,
                    // which keeps that call; only a bare decorator is applied
                    // by name to the declaration.
                    if lang == "Python" && region[n.end()..].trim_start().starts_with('(') {
                        continue;
                    }
                    let spelling: String = n.as_str().split_whitespace().collect();
                    names.push((from + n.start(), spelling));
                }
            }
        }
        let reason = if accept == Accept::Decorators {
            "decorator applied to the declaration"
        } else {
            "annotation or attribute applied to the declaration"
        };
        // A decorator is a value: a parameter or local of a callable around
        // the declaration with the decorator's name hides the import.
        let scopes: Vec<&'a Symbol> = if accept == Accept::Decorators {
            self.f
                .symbols
                .iter()
                .filter(|c| {
                    matches!(c.kind.as_str(), "function" | "method" | "constructor")
                        && c.id != s.id
                        && c.source_start_byte < s.source_start_byte
                        && s.source_end_byte <= c.source_end_byte
                })
                .collect()
        } else {
            Vec::new()
        };
        for (at, spelling) in names {
            let root = spelling.split('.').next().unwrap_or(&spelling);
            if scopes
                .iter()
                .any(|scope| covers(&shadowed(&self.masked, scope, root, &self.callables), at))
            {
                continue;
            }
            if lang == "C#" {
                let long = format!("{spelling}Attribute");
                if self.link(s, &long, at, "USES_TYPE", reason, accept, emit) {
                    continue;
                }
            }
            self.link(s, &spelling, at, "USES_TYPE", reason, accept, emit);
        }
    }

    // The span of masked source that decorates `s`: whole lines of
    // annotations directly above it, and its own text before its name.
    fn decoration(&self, s: &Symbol) -> Option<(usize, usize)> {
        let start = s.source_start_byte;
        if start > self.masked.len() || !self.masked.is_char_boundary(start) {
            return None;
        }
        let end = start
            + after_name(
                self.masked
                    .get(start..s.source_end_byte.min(self.masked.len()))?,
                &s.name,
            )?
            - s.name.len();
        let whole: &regex::Regex = match self.f.language.as_str() {
            "C#" => re!(r"^\s*(?:\[[^\[\]]*\]\s*)+$"),
            "PHP" => re!(r"^\s*(?:#\[[^\[\]]*\]\s*)+$"),
            _ => re!(r"^\s*(?:@[\w.:]+(?:\s*\([^()]*\))?\s*)+$"),
        };
        // The symbol's own line before its start can hold modifiers such as
        // `export`, and annotations, but only after any declaration the
        // line ends or opens first: in `@Mark class C { void run() {} }`
        // the annotation belongs to C, not to run.
        let line = self.masked[..start].rfind('\n').map_or(0, |i| i + 1);
        // Braces inside an annotation's arguments, `@SuppressWarnings({"a"})`,
        // do not end a declaration.
        // A parameter list still open before the declaration, as for a
        // Kotlin `class User(@Id val id: Int, val repo: Repo)` property,
        // starts the declaration after its `(` or its last `,`.
        let mut open: Vec<(usize, Option<usize>)> = Vec::new();
        let mut cut = None;
        for (i, b) in self.masked[line..start].bytes().enumerate() {
            match b {
                b'(' => open.push((i, None)),
                b')' => {
                    open.pop();
                }
                b',' => {
                    if let Some(top) = open.last_mut() {
                        top.1 = Some(i);
                    }
                }
                b'{' | b'}' | b';' if open.is_empty() => cut = Some(i),
                _ => {}
            }
        }
        if let Some(&(paren, comma)) = open.last() {
            cut = Some(comma.unwrap_or(paren));
        }
        let mut from = cut.map_or(line, |i| line + i + 1);
        // Whole annotation lines above count only when nothing precedes the
        // declaration on its own line.
        let walk = from == line;
        while walk && from > 0 {
            let above = self.masked[..from - 1].rfind('\n').map_or(0, |i| i + 1);
            let line = &self.masked[above..from - 1];
            if line.trim().is_empty() || !whole.is_match(line) {
                break;
            }
            from = above;
        }
        (from < end).then_some((from, end))
    }

    // Names in code: class literals, PHP type operators and static member
    // access, C# type arguments and `typeof`, and reads of constants. Each
    // belongs to the innermost declaration around it.
    fn bodies(&mut self, emit: &mut dyn FnMut(Relation)) {
        let lang = self.f.language.clone();
        let masked = std::mem::take(&mut self.masked);
        let mut sites: Vec<(usize, String, &'static str, &'static str, bool)> = Vec::new();
        match lang.as_str() {
            "Java" | "Groovy" => {
                for c in re!(r"([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)\s*\.\s*class\b")
                    .captures_iter(&masked)
                {
                    let m = c.get(1).unwrap();
                    sites.push((
                        m.start(),
                        m.as_str().split_whitespace().collect(),
                        "USES_TYPE",
                        "class literal",
                        false,
                    ));
                }
            }
            "Kotlin" => {
                for c in re!(r"([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)\s*::\s*class\b")
                    .captures_iter(&masked)
                {
                    let m = c.get(1).unwrap();
                    sites.push((
                        m.start(),
                        m.as_str().split_whitespace().collect(),
                        "USES_TYPE",
                        "class literal",
                        false,
                    ));
                }
            }
            "PHP" => {
                for c in re!(r"\binstanceof\s+(\\?[A-Za-z_][\w\\]*)").captures_iter(&masked) {
                    let m = c.get(1).unwrap();
                    sites.push((
                        m.start(),
                        m.as_str().into(),
                        "USES_TYPE",
                        "instanceof operand",
                        false,
                    ));
                }
                for c in re!(r"\bcatch\s*\(([^)$]*)[$)]").captures_iter(&masked) {
                    let m = c.get(1).unwrap();
                    let mut offset = m.start();
                    for part in m.as_str().split('|') {
                        let name = part.trim();
                        if !name.is_empty() {
                            sites.push((
                                offset + part.find(name).unwrap(),
                                name.into(),
                                "USES_TYPE",
                                "caught exception type",
                                false,
                            ));
                        }
                        offset += part.len() + 1;
                    }
                }
                for c in
                    re!(r"(\$?\\?[A-Za-z_][\w\\]*)\s*::\s*(\$?[A-Za-z_]\w*)").captures_iter(&masked)
                {
                    let (owner, member) = (c.get(1).unwrap(), c.get(2).unwrap());
                    let after = masked[member.end()..].trim_start();
                    if owner.as_str().starts_with('$')
                        || after.starts_with('(')
                        || matches!(owner.as_str(), "self" | "static" | "parent")
                    {
                        continue;
                    }
                    let reason = if member.as_str() == "class" {
                        "class name literal"
                    } else {
                        "static member access"
                    };
                    sites.push((
                        owner.start(),
                        owner.as_str().into(),
                        "USES_TYPE",
                        reason,
                        false,
                    ));
                }
            }
            "C#" => {
                // The operand with its type arguments, `typeof(List<Widget>)`.
                for c in re!(r"\btypeof\s*\(\s*([A-Za-z_][\w.]*(?:\s*<[\w\s.,<>\[\]?]*>)?)")
                    .captures_iter(&masked)
                {
                    let m = c.get(1).unwrap();
                    let (head, args) = m.as_str().split_once('<').unwrap_or((m.as_str(), ""));
                    sites.push((
                        m.start(),
                        head.trim().into(),
                        "USES_TYPE",
                        "typeof operand",
                        false,
                    ));
                    for name in type_names(args) {
                        let offset = name.as_ptr() as usize - masked.as_ptr() as usize;
                        sites.push((offset, name.into(), "USES_TYPE", "typeof operand", false));
                    }
                }
                csharp_type_arguments(&masked, &mut sites);
            }
            _ => {}
        }
        self.masked = masked;
        sites.sort_by_key(|s| s.0);
        let owners = Owners::new(self.f);
        let mut cursor = owners.cursor();
        for (at, spelling, kind, reason, code) in sites {
            let Some(from) = cursor.at(at) else {
                continue;
            };
            // A member declaration's own type is the field pass's to relate.
            if code && !matches!(from.kind.as_str(), "function" | "method" | "constructor") {
                continue;
            }
            self.link(from, &spelling, at, kind, reason, Accept::Types, emit);
        }
        self.reads(&owners, emit);
    }

    // Reads of constants, by bare name or through their owner.
    fn reads(&mut self, owners: &Owners<'a>, emit: &mut dyn FnMut(Relation)) {
        let lang = self.f.language.clone();
        if !matches!(
            lang.as_str(),
            "Go" | "JavaScript" | "TypeScript" | "Vue" | "Java" | "C#" | "PHP"
        ) || self.constants.is_empty()
        {
            return;
        }
        // Local names that import a constant under another name.
        let constants = self.constants;
        let aliases: HashSet<String> = if js(&lang) {
            self.bindings()
                .iter()
                .filter(|(local, b)| {
                    b.member
                        .as_deref()
                        .is_some_and(|m| m != local.as_str() && constants.contains_key(m))
                })
                .map(|(local, _)| local.clone())
                .collect()
        } else {
            HashSet::new()
        };
        let masked = std::mem::take(&mut self.masked);
        let mut cursor = owners.cursor();
        let mut seen = HashSet::new();
        let mut hidden = HashMap::new();
        let callables = std::mem::take(&mut self.callables);
        for m in re!(r"\$?[A-Za-z_]\w*").find_iter(&masked) {
            let name = m.as_str();
            if name.starts_with('$')
                || !self.constants.contains_key(name) && !aliases.contains(name)
            {
                continue;
            }
            let bytes = masked.as_bytes();
            let before = masked[..m.start()].trim_end();
            let after = masked[m.end()..].trim_start();
            // A call, an assignment, a declaration or an object key is
            // not a read of the constant.
            if after.starts_with('(')
                || after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>")
                || after.starts_with(":=")
                || after.starts_with(':')
                    && !after.starts_with("::")
                    && (before.ends_with('{') || before.ends_with(','))
                || bytes.get(m.end()) == Some(&b'\\')
                || before.ends_with('\\')
                || before.ends_with("->")
                || before.ends_with("?.")
            {
                continue;
            }
            let Some(from) = cursor.at(m.start()) else {
                // Module code outside every declaration reads for the file,
                // `console.log(LIMIT)`, but an import or re-export names it.
                if js(&lang) && !module_import(&masked, m.start()) {
                    let target = match before.strip_suffix('.') {
                        Some(q) => {
                            let q = q.trim_end();
                            let owner = trailing_word(q);
                            let path = q[..q.len() - owner.len()].trim_end();
                            if owner.is_empty() || path.ends_with('.') {
                                None
                            } else {
                                self.imported_constant(owner, name)
                            }
                        }
                        None => self.module_constant(name),
                    };
                    let file = self.f;
                    if let Some((to, res)) = target {
                        if seen.insert((file.id.as_str(), to.id.as_str())) {
                            let mut r = self.relation(
                                to,
                                to,
                                res,
                                "READS_FIELD",
                                "read of a constant",
                                m.start(),
                                name,
                            );
                            r.from_id = file.id.clone();
                            emit(r);
                        }
                    }
                }
                continue;
            };
            // The name a declaration declares, such as a field named like a constant.
            if from.name == name && name_offset(self.f, from) == m.start() {
                continue;
            }
            let target = if let Some(q) = before.strip_suffix("::") {
                if lang != "PHP" {
                    continue;
                }
                let owner = q
                    .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '\\'))
                    .next()
                    .unwrap();
                if matches!(owner, "self" | "static") {
                    self.enclosing_constant(from, name)
                } else {
                    self.member_constant(from, owner, name, m.start())
                }
            } else if let Some(q) = before.strip_suffix('.') {
                let q = q.trim_end();
                let owner = trailing_word(q);
                // `a.b.NAME` and `this.NAME` are not supported owners.
                let path = q[..q.len() - owner.len()].trim_end();
                if owner.is_empty() || path.ends_with('.') {
                    continue;
                }
                match lang.as_str() {
                    "Java" | "C#" => self.member_constant(from, owner, name, m.start()),
                    // A parameter or local named like the import hides it.
                    _ if cursor.enclosing().any(|scope| {
                        covers(
                            hidden
                                .entry((scope.id.as_str(), owner))
                                .or_insert_with(|| shadowed(&masked, scope, owner, &callables)),
                            m.start(),
                        )
                    }) =>
                    {
                        continue;
                    }
                    _ => self.imported_constant(owner, name),
                }
            } else {
                // The reader or any declaration around it, such as the
                // function a closure captures from, can declare the name.
                if lang == "PHP"
                    || cursor.enclosing().any(|scope| {
                        covers(
                            hidden
                                .entry((scope.id.as_str(), name))
                                .or_insert_with(|| shadowed(&masked, scope, name, &callables)),
                            m.start(),
                        )
                    })
                {
                    continue;
                }
                match lang.as_str() {
                    "Java" | "C#" => self.enclosing_constant(from, name),
                    "Go" => self.package_constant(name),
                    _ => self.module_constant(name),
                }
            };
            let Some((to, res)) = target else {
                continue;
            };
            if to.id == from.id || !seen.insert((from.id.as_str(), to.id.as_str())) {
                continue;
            }
            emit(self.relation(
                from,
                to,
                res,
                "READS_FIELD",
                "read of a constant",
                m.start(),
                name,
            ));
        }
        self.masked = masked;
        self.callables = callables;
    }

    fn children(&self, owner: &Symbol, name: &str) -> Option<&'a Symbol> {
        self.constants
            .get(name)?
            .iter()
            .copied()
            .find(|c| c.container_id == owner.id)
    }

    // `Owner.NAME` in Java and C#, `Owner::NAME` in PHP.
    fn member_constant(
        &mut self,
        from: &'a Symbol,
        owner: &str,
        name: &str,
        at: usize,
    ) -> Option<(&'a Symbol, &'static str)> {
        let (ty, res) = self.target(from, owner, at, Accept::Types)?;
        Some((self.children(ty, name)?, res))
    }

    // A bare name inside a type reads that type's constant, or an enclosing one's.
    fn enclosing_constant(&self, from: &Symbol, name: &str) -> Option<(&'a Symbol, &'static str)> {
        let mut id = from.container_id.as_str();
        if is_type(from) {
            id = from.id.as_str();
        }
        while let Some(owner) = self.by_id.get(id).copied() {
            if is_type(owner) {
                if let Some(c) = self.children(owner, name) {
                    return Some((c, "exact"));
                }
            }
            id = owner.container_id.as_str();
        }
        None
    }

    // A bare Go name reads a constant of its own package.
    fn package_constant(&self, name: &str) -> Option<(&'a Symbol, &'static str)> {
        let dir = directory(&self.f.path);
        let test = self.f.path.ends_with("_test.go");
        let mut candidates = self.constants.get(name)?.iter().copied().filter(|c| {
            c.language == "Go"
                && directory(&c.file_path) == dir
                && (test || !c.file_path.ends_with("_test.go"))
        });
        let first = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        Some((
            first,
            if first.file_path == self.f.path {
                "exact"
            } else {
                "package"
            },
        ))
    }

    // A bare JavaScript or TypeScript name reads a constant of its own module
    // or one it imports, directly or through re-exports.
    fn module_constant(&mut self, name: &str) -> Option<(&'a Symbol, &'static str)> {
        let path = self.f.path.clone();
        if let Some(local) = self
            .constants
            .get(name)
            .and_then(|c| c.iter().copied().find(|c| c.file_path == path))
        {
            return Some((local, "exact"));
        }
        let constants = self.constants;
        let binding = self.bindings().get(name)?;
        if binding.module || binding.external_package() {
            return None;
        }
        // `import { LIMIT as OTHER }` reads LIMIT under the local name OTHER.
        let member = binding.member.as_deref().unwrap_or(name);
        let candidates = constants.get(member)?.clone();
        unique(
            candidates
                .into_iter()
                .filter(|c| js(&c.language) && binding.matches_call(&path, &c.file_path)),
        )
        .map(|c| (c, "import_resolved"))
    }

    // `alias.NAME`: a Go package or a JavaScript namespace import.
    fn imported_constant(&mut self, alias: &str, name: &str) -> Option<(&'a Symbol, &'static str)> {
        let path = self.f.path.clone();
        let go = self.f.language == "Go";
        let candidates = self.constants.get(name)?.clone();
        let binding = self.bindings().get(alias)?;
        if !go && (!(binding.module || binding.js_namespace) || binding.external_package()) {
            return None;
        }
        unique(candidates.into_iter().filter(|c| {
            (if go {
                c.language == "Go"
            } else {
                js(&c.language)
            }) && c.file_path != path
                && binding.matches(&path, &c.file_path)
        }))
        .map(|c| (c, "import_resolved"))
    }
}

fn unique<'a>(mut items: impl Iterator<Item = &'a Symbol>) -> Option<&'a Symbol> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Accept {
    Types,
    // A decorator can be any callable.
    Decorators,
    // A JVM annotation names a type or a Java `@interface`.
    Annotations,
}

fn annotation(s: &Symbol) -> bool {
    is_type(s) || s.kind == "annotation"
}

fn decorator(s: &Symbol) -> bool {
    is_type(s) || s.kind == "function"
}

// Whether the reader declares `name` itself, as a parameter or a local.
// Bindings inside a callable nested in `from` are that callable's own, so
// occurrences within `nested` (absolute byte ranges) are skipped; a nested
// callable's own name, at the start of its range, still counts.
fn shadowed(
    masked: &str,
    from: &Symbol,
    name: &str,
    nested: &[(usize, usize)],
) -> Vec<(usize, usize)> {
    let scope = (
        from.source_start_byte,
        from.source_end_byte.min(masked.len()),
    );
    if from
        .parameter_names
        .as_ref()
        .is_some_and(|p| p.iter().any(|n| n == name))
    {
        return vec![scope];
    }
    let Some(body) = masked.get(scope.0..scope.1) else {
        return Vec::new();
    };
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let mut blocks = Vec::new();
    // The declaration's own header ends at its first brace; a parameter
    // list ends there or at an arrow, whichever comes first.
    let open = body.find('{').unwrap_or(0);
    let header = match (body.find('{'), body.find("=>")) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b).unwrap_or(0),
    };
    for (i, _) in body.match_indices(name) {
        let b = body.as_bytes();
        if i > 0 && word(b[i - 1]) || b.get(i + name.len()).copied().is_some_and(word) {
            continue;
        }
        // `nested` is sorted by start: only callables that start inside
        // `from` and before the occurrence can hold it.
        let at = from.source_start_byte + i;
        let lo = nested.partition_point(|&(start, _)| start <= from.source_start_byte);
        let hi = nested.partition_point(|&(start, _)| start < at);
        if nested[lo..hi.max(lo)].iter().any(|&(_, end)| at < end) {
            continue;
        }
        let before = body[..i].trim_end();
        let after = body[i + name.len()..].trim_start();
        let keyword_before = |k: &str| {
            before
                .strip_suffix(k)
                .is_some_and(|p| !p.as_bytes().last().copied().is_some_and(word))
        };
        // A typed local, `int LIMIT = 2;` or `for (int LIMIT : xs)`: a type
        // token before the name, and a declarator after it. A keyword before
        // the name, as in `return LIMIT;`, is a read.
        let token = trailing_word(before);
        let declarator =
            after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>")
                || after.starts_with(';')
                || after.starts_with(',') && !before.ends_with(',');
        // `for (int LIMIT : xs)` names a plain type before the colon.
        let typed = !token.is_empty()
            && !keyword(token)
            && (declarator || after.starts_with(':') && !after.starts_with("::"))
            || declarator && closes_type(before);
        // A parameter in the declaration's own header binds the whole
        // callable; a binding position, not a default value: `(n = LIMIT)`
        // reads the constant.
        let parameter = i < open
            && body[..i].contains('(')
            && (before.ends_with('(')
                || before.ends_with(',')
                || before.ends_with("...")
                // A typed parameter, `int LIMIT)`.
                || !token.is_empty() && !keyword(token))
            && (after.starts_with(':') || after.starts_with(',') || after.starts_with(')'));
        // A destructuring pattern, `const { LIMIT } = o` or `[a, LIMIT]`.
        let pattern = destructured(body, i, after, header);
        if parameter || keyword_before("var") || pattern == Some(Pattern::Parameter) {
            return vec![scope];
        }
        // A Go grouped declaration, `const ( LIMIT = 2 )` or `var (...)`:
        // the name opens a line or the group inside an unclosed `(` that
        // follows the keyword.
        let line_start = {
            let lead = body[..i].trim_end_matches([' ', '\t', '\r']);
            lead.is_empty() || lead.ends_with(['\n', '('])
        };
        let grouped = line_start
            && (after.starts_with('=') && !after.starts_with("==")
                || after.starts_with(',')
                || after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*' || c == '['))
            && go_group(body, i);
        if keyword_before("const")
            || keyword_before("let")
            || typed
            || grouped
            || after.starts_with(":=")
        {
            blocks.push(at);
        } else if let Some(Pattern::Local(start)) = pattern {
            blocks.push(scope.0 + start);
        }
    }
    // A block-scoped binding hides the name from its declaration to the end
    // of the innermost block around it; one pass finds every block.
    blocks.sort_unstable();
    block_ends(masked.as_bytes(), scope, &blocks)
        .into_iter()
        .zip(blocks)
        .map(|(end, at)| (at, end))
        .collect()
}

// The end of the innermost brace block around each position of `at`
// (sorted) inside `scope`, or the end of the scope for a position in none,
// found in one pass over the scope.
fn block_ends(b: &[u8], scope: (usize, usize), at: &[usize]) -> Vec<usize> {
    let mut open = vec![None; at.len()];
    let mut close = HashMap::new();
    let mut stack = Vec::new();
    let mut next = 0;
    for (i, &c) in b.iter().enumerate().take(scope.1).skip(scope.0) {
        while next < at.len() && at[next] <= i {
            open[next] = stack.last().copied();
            next += 1;
        }
        match c {
            b'{' => stack.push(i),
            b'}' => {
                if let Some(o) = stack.pop() {
                    close.insert(o, i);
                }
            }
            _ => {}
        }
    }
    open.into_iter()
        .map(|o| o.and_then(|o| close.get(&o).copied()).unwrap_or(scope.1))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pattern {
    // `const { LIMIT } = o`, block-scoped like the declaration, which
    // starts at this byte, before the pattern's own brace.
    Local(usize),
    // `function f({ LIMIT })`, bound for the whole callable.
    Parameter,
}

// Whether the name at `i` of `body` is bound by a destructuring pattern:
// inside an unclosed `{` or `[` that a declaration keyword or the
// callable's own parameter list opens, in a binding position (not an object
// value or a key). `header` is where the parameter list ends: the first `{`
// or `=>` of the declaration.
fn destructured(body: &str, i: usize, after: &str, header: usize) -> Option<Pattern> {
    let before = body[..i].trim_end();
    if !before.ends_with(['{', '[', ',', ':']) || !after.starts_with([',', '}', ']', '=']) {
        return None;
    }
    if after.starts_with("==") || after.starts_with("=>") {
        return None;
    }
    pattern_at(body, i, header, 0)
}

// The pattern whose unclosed `{` or `[` encloses byte `i`, if a declaration
// keyword or the parameter list opens it, directly or around an enclosing
// pattern, `{ a: { LIMIT } }`.
fn pattern_at(body: &str, i: usize, header: usize, nesting: usize) -> Option<Pattern> {
    if nesting > 16 {
        return None;
    }
    let floor = i.saturating_sub(4096);
    let mut depth = 0usize;
    for (p, b) in body.as_bytes()[floor..i].iter().enumerate().rev() {
        let p = floor + p;
        match b {
            b'}' | b']' => depth += 1,
            b'{' | b'[' if depth > 0 => depth -= 1,
            b'{' | b'[' => {
                let head = body[..p].trim_end();
                let keyword = ["const", "let", "var"].iter().any(|k| {
                    head.strip_suffix(k).is_some_and(|rest| {
                        !rest
                            .as_bytes()
                            .last()
                            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'$')
                    })
                });
                if keyword {
                    return Some(Pattern::Local(head.len()));
                }
                // The callable's own parameter list, before its body.
                if head.ends_with(['(', ',']) && p < header && body[..p].contains('(') {
                    return Some(Pattern::Parameter);
                }
                if head.ends_with([':', ',', '[', '{']) {
                    return pattern_at(body, p, header, nesting + 1);
                }
                return None;
            }
            b';' | b'(' | b')' => return None,
            _ => {}
        }
    }
    None
}

// Whether the name at `i` of `body` starts a line of, or opens, a Go
// `const (...)` or `var (...)` group.
fn go_group(body: &str, i: usize) -> bool {
    // A group lies within a bounded window before the name.
    let floor = i.saturating_sub(4096);
    let mut depth = 0usize;
    for (p, b) in body.as_bytes()[floor..i].iter().enumerate().rev() {
        let p = floor + p;
        match b {
            b')' => depth += 1,
            b'(' if depth > 0 => depth -= 1,
            b'(' => {
                let head = body[..p].trim_end();
                return ["const", "var"].iter().any(|k| {
                    head.strip_suffix(k).is_some_and(|rest| {
                        !rest
                            .as_bytes()
                            .last()
                            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                    })
                });
            }
            b'{' | b'}' | b';' => return false,
            _ => {}
        }
    }
    false
}

// Whether `at` lies in one of the ranges where a binding hides a name.
fn covers(ranges: &[(usize, usize)], at: usize) -> bool {
    ranges.iter().any(|&(start, end)| start <= at && at < end)
}

// The trailing run of identifier bytes of `text`. Identifier bytes are ASCII,
// so the run always starts on a character boundary.
fn trailing_word(text: &str) -> &str {
    let run = text
        .bytes()
        .rev()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
        .count();
    &text[text.len() - run..]
}

// Whether `before` ends with a type spelled with punctuation: generic
// arguments `List<T>`, an array `int[]` or a nullable `int?`. A comparison
// `n > LIMIT`, an arrow `=> LIMIT` or a ternary or coalescing `?` is no type.
fn closes_type(before: &str) -> bool {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = before.as_bytes();
    if let Some(head) = before.strip_suffix("[]") {
        return head.as_bytes().last().copied().is_some_and(word) || closes_type(head);
    }
    if let Some(head) = before.strip_suffix('?') {
        return head.as_bytes().last().copied().is_some_and(word);
    }
    if !before.ends_with('>') {
        return false;
    }
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate().rev() {
        match b {
            b'>' => depth += 1,
            b'<' => {
                depth -= 1;
                if depth == 0 {
                    return i > 0 && word(bytes[i - 1]);
                }
            }
            b if word(b) || b" \t.,?[]".contains(&b) => {}
            _ => return false,
        }
    }
    false
}

// The byte ranges of the file's callables, sorted by start.
fn callable_spans(f: &File) -> Vec<(usize, usize)> {
    let mut spans: Vec<_> = f
        .symbols
        .iter()
        .filter(|s| {
            s.language == f.language
                && matches!(s.kind.as_str(), "function" | "method" | "constructor")
        })
        .map(|s| (s.source_start_byte, s.source_end_byte))
        .collect();
    spans.sort_unstable();
    spans
}

// Whether byte `at` of masked module code lies in an import or a
// re-export statement. A statement starts after the previous semicolon or
// on its own line, so semicolon-free modules work; a name inside the braces
// of an import that spans lines belongs to that import.
fn module_import(masked: &str, at: usize) -> bool {
    let word = |text: &str, keyword: &str| {
        text.strip_prefix(keyword).is_some_and(|rest| {
            !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        })
    };
    let declares = |statement: &str| {
        word(statement, "import") && !statement[6..].trim_start().starts_with(['(', '.'])
            || word(statement, "export")
                && (statement[6..].trim_start().starts_with(['{', '*'])
                    // `export default LIMIT` exports the binding itself.
                    || statement[6..].trim() == "default")
    };
    let semi = masked[..at].rfind(';').map_or(0, |i| i + 1);
    let line = masked[..at].rfind('\n').map_or(0, |i| i + 1);
    if declares(masked[semi.max(line)..at].trim_start()) {
        return true;
    }
    // The innermost unclosed brace before the name, within a bounded
    // window of its statement.
    let floor = semi.max(at.saturating_sub(4096));
    let mut depth = 0usize;
    for (i, b) in masked.as_bytes()[floor..at].iter().enumerate().rev() {
        match b {
            b'}' => depth += 1,
            b'{' if depth > 0 => depth -= 1,
            b'{' => {
                let brace = floor + i;
                // The braces of `import {` or `export {`, never the object
                // of `export default {`.
                let head = masked[..brace].rfind('\n').map_or(0, |i| i + 1);
                let head = masked[head.max(semi)..brace].trim();
                return word(head, "import") || head == "export";
            }
            _ => {}
        }
    }
    false
}

// Words that can stand before a value without declaring it.
fn keyword(token: &str) -> bool {
    matches!(
        token,
        "return"
            | "case"
            | "throw"
            | "yield"
            | "await"
            | "else"
            | "in"
            | "of"
            | "is"
            | "as"
            | "new"
            | "typeof"
            | "instanceof"
            | "not"
            | "and"
            | "or"
            | "do"
            | "goto"
            | "echo"
            | "print"
            | "delete"
            | "void"
            | "assert"
            | "default"
            | "export"
            | "out"
            | "ref"
    )
}

// The innermost symbol around each byte, visited in increasing order.
struct Owners<'a> {
    spans: Vec<&'a Symbol>,
}

impl<'a> Owners<'a> {
    fn new(f: &'a File) -> Self {
        let mut spans: Vec<_> = f
            .symbols
            .iter()
            .filter(|s| s.language == f.language && s.source_start_byte < s.source_end_byte)
            .collect();
        spans.sort_by_key(|s| (s.source_start_byte, std::cmp::Reverse(s.source_end_byte)));
        Self { spans }
    }

    fn cursor(&self) -> Cursor<'_, 'a> {
        Cursor {
            spans: &self.spans,
            next: 0,
            stack: Vec::new(),
        }
    }
}

struct Cursor<'o, 'a> {
    spans: &'o [&'a Symbol],
    next: usize,
    stack: Vec<&'a Symbol>,
}

impl<'a> Cursor<'_, 'a> {
    // The scopes that can declare a name around the last position visited,
    // innermost first: the innermost declaration, and every callable around
    // it. A type's body declares its members, not locals.
    fn enclosing(&self) -> impl Iterator<Item = &'a Symbol> + '_ {
        self.stack.iter().rev().enumerate().filter_map(|(i, s)| {
            (i == 0 || matches!(s.kind.as_str(), "function" | "method" | "constructor"))
                .then_some(*s)
        })
    }

    fn at(&mut self, at: usize) -> Option<&'a Symbol> {
        while let Some(&s) = self
            .spans
            .get(self.next)
            .filter(|s| s.source_start_byte <= at)
        {
            while self
                .stack
                .last()
                .is_some_and(|top| top.source_end_byte <= s.source_start_byte)
            {
                self.stack.pop();
            }
            self.stack.push(s);
            self.next += 1;
        }
        while self
            .stack
            .last()
            .is_some_and(|top| top.source_end_byte <= at)
        {
            self.stack.pop();
        }
        self.stack.last().copied()
    }
}

// C# generic type arguments in code, such as `Get<Widget>()`,
// `new List<Widget>()` or `List<Widget> items = ...`.
fn csharp_type_arguments(
    masked: &str,
    sites: &mut Vec<(usize, String, &'static str, &'static str, bool)>,
) {
    for m in re!(r"[A-Za-z_]\w*<").find_iter(masked) {
        let open = m.end() - 1;
        // Type arguments hold only names and punctuation, so the scan stops
        // at the first other byte: a comparison never runs far.
        let mut depth = 0usize;
        let mut close = None;
        for (i, &b) in masked.as_bytes()[open..].iter().enumerate() {
            match b {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                b if b.is_ascii_alphanumeric() || b" _.,[]?\t\r\n".contains(&b) => {}
                _ => break,
            }
        }
        let Some(close) = close.filter(|&c| c > open + 1) else {
            continue;
        };
        let args = &masked[open + 1..close];
        let after = masked[close + 1..].trim_start();
        let declaration = re!(r"^[A-Za-z_]\w*\s*(?:[=;,)]|\bin\b)").is_match(after);
        if !(after.starts_with('(') || after.starts_with('.') || declaration) {
            continue;
        }
        for name in type_names(args) {
            let offset = name.as_ptr() as usize - masked.as_ptr() as usize;
            sites.push((offset, name.into(), "USES_TYPE", "type argument", true));
        }
    }
}

// The identifiers of a type expression that can name a declared type: the
// last segment of each path, never a qualifier or a builtin.
fn type_names(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for path in type_paths(text) {
        let leaf = path.rsplit(['.', ':', '\\']).next().unwrap().trim();
        if !out.contains(&leaf) {
            out.push(leaf);
        }
    }
    out
}

// Each path of a type expression whose last segment can name a declared
// type, spelled whole. A path rooted in a standard library, such as
// `std::ops::Range`, names no repository type.
fn type_paths(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for m in
        re!(r"[A-Za-z_][A-Za-z0-9_]*(?:\s*(?:\.|::|\\)\s*[A-Za-z_][A-Za-z0-9_]*)*").find_iter(text)
    {
        let path = m.as_str();
        let root = path.split(['.', ':', '\\']).next().unwrap().trim();
        let leaf = path.rsplit(['.', ':', '\\']).next().unwrap().trim();
        if root != leaf
            && matches!(
                root,
                "std"
                    | "core"
                    | "alloc"
                    | "boost"
                    | "java"
                    | "javax"
                    | "kotlin"
                    | "scala"
                    | "System"
                    | "Microsoft"
            )
        {
            continue;
        }
        if likely_type(leaf) && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

// Byte offset just past the first whole-word `name` in `text`.
fn after_name(text: &str, name: &str) -> Option<usize> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let b = text.as_bytes();
    text.match_indices(name)
        .find(|(i, _)| {
            !(*i > 0 && word(b[i - 1])) && !b.get(i + name.len()).copied().is_some_and(word)
        })
        .map(|(i, _)| i + name.len())
}

fn name_offset(f: &File, s: &Symbol) -> usize {
    let end = s.source_end_byte.min(f.content.len());
    let start = s.source_start_byte.min(end);
    std::str::from_utf8(&f.content[start..end])
        .ok()
        .and_then(|t| after_name(t, &s.name))
        .map_or(start, |i| start + i - s.name.len())
}

// The index of the delimiter closing the one at `open`.
fn balanced(text: &str, open: usize, o: u8, c: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &b) in text.as_bytes().iter().enumerate().skip(open) {
        if b == o {
            depth += 1;
        } else if b == c {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

// The comma-separated items of `text[from..to]` outside nested brackets.
fn split_top(text: &str, from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = from;
    for (i, b) in text.as_bytes()[from..to].iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth -= 1,
            b',' if depth == 0 => {
                out.push((start, from + i));
                start = from + i + 1;
            }
            _ => {}
        }
    }
    out.push((start, to));
    out
}

// The brace depth at each byte of `text`.
fn depths(text: &str) -> Vec<u16> {
    let mut depth = 0u16;
    text.bytes()
        .map(|b| {
            match b {
                b'{' => depth += 1,
                b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth
        })
        .collect()
}

// Restores the code inside `${...}` of JavaScript template literals, which
// the string masker blanks with the literal: `${LIMIT}` reads LIMIT. String
// literals inside a substitution stay blank; nested templates recurse.
fn template_expressions(text: &[u8], masked: &mut [u8]) {
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            b'/' if text.get(i + 1) == Some(&b'/') => {
                while i < text.len() && text[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if text.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < text.len() && &text[i..i + 2] != b"*/" {
                    i += 1;
                }
                i += 2;
            }
            b'\'' | b'"' => i = skip_string(text, i),
            b'`' => i = template(text, masked, i),
            _ => i += 1,
        }
    }
}

// The index after the quoted string at `start`, which ends at its quote or
// the end of the line.
fn skip_string(text: &[u8], start: usize) -> usize {
    let quote = text[start];
    let mut i = start + 1;
    while i < text.len() && text[i] != quote && text[i] != b'\n' {
        i += if text[i] == b'\\' { 2 } else { 1 };
    }
    i + 1
}

// Restores the substitutions of the template at `start` and returns the
// index after it.
fn template(text: &[u8], masked: &mut [u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < text.len() {
        match text[i] {
            b'\\' => i += 2,
            b'`' => return i + 1,
            b'$' if text.get(i + 1) == Some(&b'{') => {
                i += 2;
                let mut depth = 1usize;
                while i < text.len() && depth > 0 {
                    match text[i] {
                        // Comments in a substitution stay blank.
                        b'/' if text.get(i + 1) == Some(&b'/') => {
                            while i < text.len() && text[i] != b'\n' {
                                i += 1;
                            }
                            continue;
                        }
                        b'/' if text.get(i + 1) == Some(&b'*') => {
                            i += 2;
                            while i + 1 < text.len() && &text[i..i + 2] != b"*/" {
                                i += 1;
                            }
                            i += 2;
                            continue;
                        }
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        b'\'' | b'"' => {
                            i = skip_string(text, i);
                            continue;
                        }
                        b'`' => {
                            i = template(text, masked, i);
                            continue;
                        }
                        _ => {}
                    }
                    if depth > 0 {
                        masked[i] = text[i];
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    i
}

// Blanks the bodies of JavaScript regular expression literals, which the
// string masker leaves: `/ERROR/.test(s)` reads no binding named ERROR. A
// slash opens a literal where an operand is expected: after an operator,
// an opening bracket, a comma, a line start or a keyword such as return.
fn mask_regexps(masked: String) -> String {
    let mut bytes = masked.into_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'/' || bytes.get(i + 1).is_some_and(|b| matches!(b, b'/' | b'*')) {
            i += 1;
            continue;
        }
        // The previous non-blank byte, found without rereading the prefix.
        let mut k = i;
        while k > 0 && matches!(bytes[k - 1], b' ' | b'\t' | b'\r') {
            k -= 1;
        }
        let word_start = bytes[..k]
            .iter()
            .rposition(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')))
            .map_or(0, |p| p + 1);
        // `</a>` closes a JSX tag and `/>` ends one, and after a postfix
        // `n++` a slash divides: none of them opens a literal.
        let postfix = k > 1 && matches!(&bytes[k - 2..k], b"++" | b"--");
        if bytes.get(i + 1) == Some(&b'>') || k > 0 && bytes[k - 1] == b'<' || postfix {
            i += 1;
            continue;
        }
        let operand = k == 0
            || b"(,=:[!&|?{};+-*%>~^\n".contains(&bytes[k - 1])
            || matches!(
                &bytes[word_start..k],
                b"return" | b"typeof" | b"case" | b"in" | b"of" | b"yield" | b"await" | b"void"
            );
        if !operand {
            i += 1;
            continue;
        }
        // Scan to the closing slash on the same line, outside a class.
        let mut j = i + 1;
        let mut class = false;
        let mut end = None;
        while j < bytes.len() && bytes[j] != b'\n' {
            match bytes[j] {
                b'\\' => j += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => {
                    end = Some(j);
                    break;
                }
                _ => {}
            }
            j += 1;
        }
        let Some(end) = end else {
            i += 1;
            continue;
        };
        for b in &mut bytes[i + 1..end] {
            if !matches!(*b, b'\r' | b'\n') {
                *b = b' ';
            }
        }
        i = end + 1;
    }
    String::from_utf8(bytes).unwrap_or_default()
}

// Source with comments and string bodies blanked, offsets preserved.
fn mask(language: &str, path: &str, text: &str) -> String {
    match language {
        "Python" => python::mask(text),
        "PHP" => {
            let mut masked = resolver::masked(text).into_bytes();
            let mut i = 0;
            while i < masked.len() {
                if masked[i] == b'#' && masked.get(i + 1) != Some(&b'[') {
                    while i < masked.len() && masked[i] != b'\n' {
                        masked[i] = b' ';
                        i += 1;
                    }
                }
                i += 1;
            }
            String::from_utf8(masked).unwrap_or_default()
        }
        "JavaScript" | "TypeScript" | "Vue" => {
            let mut masked = resolver::masked(text).into_bytes();
            template_expressions(text.as_bytes(), &mut masked);
            let mut masked =
                mask_regexps(String::from_utf8(masked).unwrap_or_default()).into_bytes();
            // JSX text children are prose, `<p>LIMIT</p>`; a `.ts` file has
            // no JSX, and its `<T>` casts must stay code.
            if matches!(extension(path), "jsx" | "tsx" | "js" | "mjs" | "cjs") {
                jsx::mask_text(&mut masked);
            }
            String::from_utf8(masked).unwrap_or_default()
        }
        _ => resolver::masked(text),
    }
}

mod jsx;

#[cfg(test)]
mod tests;
