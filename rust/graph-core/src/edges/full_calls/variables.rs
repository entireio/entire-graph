use super::*;
use hierarchy::{last_segment, strip_generics};

/// TypeScript allows the same property name across several classes in a
/// file. A conflicting short name is deliberately left unresolved.
#[derive(Default)]
pub(super) struct Annotations {
    inferred: HashMap<String, String>,
    conflict: HashSet<String>,
}
impl Annotations {
    pub(super) fn record(&mut self, name: &str, raw: &str) {
        let t = raw.trim();
        let t = t
            .strip_prefix("readonly ")
            .unwrap_or(t)
            .trim_start_matches('?')
            .trim_end_matches(['?', '!']);
        let t = strip_generics(t);
        let ty = last_segment(&t);
        if !crate::unicode::capitalised(ty) || name.is_empty() {
            return;
        }
        let ty = if t.contains('.') { t.as_str() } else { ty };
        if self.inferred.get(name).is_some_and(|s| s != ty) {
            self.conflict.insert(name.into());
        } else {
            self.inferred.insert(name.into(), ty.into());
        }
    }
    pub(super) fn finish(mut self) -> HashMap<String, String> {
        self.inferred
            .retain(|name, _| !self.conflict.contains(name));
        self.inferred
    }
}
pub(super) fn properties(file: &File) -> HashMap<String, String> {
    let stripped = resolver::masked(&String::from_utf8_lossy(&file.content));
    let offsets: Vec<_> = std::iter::once(0)
        .chain(stripped.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut out = Annotations::default();
    for field in file.symbols.iter().filter(|s| s.kind == "field") {
        if let Some((_, ty)) = field.signature.split_once(':') {
            out.record(&field.name, ty)
        }
        let Some(&start) = offsets.get(field.start_line.saturating_sub(1)) else {
            continue;
        };
        let end = offsets
            .get(field.end_line)
            .map_or(stripped.len(), |i| i - 1);
        let Some(block) = stripped.get(start..end) else {
            continue;
        };
        for pattern in [
            re!(
                r"\b([A-Za-z_$][\w$]*)\s*[!?]?\s*:\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?(?:<[^>\n]*>)?)"
            ),
            re!(
                r"\b([A-Za-z_$][\w$]*)\s*[!?]?\s*=\s*inject\s*(?:<[^>\n]*>)?\(\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\b"
            ),
            re!(r"\b([A-Za-z_$][\w$]*)\s*[!?]?\s*=\s*new\s+([A-Z][A-Za-z0-9_$]*)\s*\("),
        ] {
            if let Some(c) = pattern.captures_iter(block).find(|c| c[1] == field.name) {
                out.record(&field.name, &c[2])
            }
        }
    }
    for c in re!(r"\b(?:(?:public|protected|private|readonly|override)\s+)+([A-Za-z_$][\w$]*)\s*[!?]?\s*:\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?(?:<[^>\n]*>)?)").captures_iter(&stripped){
        out.record(&c[1],&c[2]);
    }
    out.finish()
}

#[derive(Clone, Copy)]
pub(in crate::edges) enum Source {
    Parameter,
    Local,
    Factory,
    Property,
}
pub(in crate::edges) type Types = HashMap<String, (String, Source)>;

pub(in crate::edges) fn parameter_types(signature: &str, types: &mut Types) {
    let Some(body) = signature
        .split_once('(')
        .and_then(|(_, s)| s.rsplit_once(')'))
        .map(|(s, _)| strip_generics(s))
    else {
        return;
    };
    for param in body.split(',') {
        let param = param.split('=').next().unwrap().trim();
        if param.contains('\\') || param.starts_with('?') {
            if let Some(c) =
                re!(r"^\??(\\?(?:[A-Za-z_]\w*\\)*[A-Za-z_]\w*)\s+&?\$(\w+)\b").captures(param)
            {
                types.insert(c[2].into(), (c[1].into(), Source::Parameter));
                continue;
            }
        }
        for (i,pattern) in [
            re!(r"^\s*([A-Za-z_$][A-Za-z0-9_$]*)\??\s*:\s*(?:&\s*)*(?:'[A-Za-z_]\w*\s+)?(?:mut\s+)?\??((?:[A-Za-z_]\w*\.)*[A-Z][A-Za-z0-9_]*)\b"),
            re!(r"^\s*(?:(?:final|out|ref|in|params|this|scoped|readonly)\s+)*(?:[*&]\s*)?((?:[A-Za-z_]\w*\.)*[A-Z][A-Za-z0-9_]*)\s*\??\s+\$?([A-Za-z_][A-Za-z0-9_]*)\b"),
            re!(r"^\s*\$?([A-Za-z_][A-Za-z0-9_]*)\s+(?:[*&]\s*)?([A-Z][A-Za-z0-9_]*)\b")
        ].into_iter().enumerate(){
            if let Some(c)=pattern.captures(param){
                let (name,ty)=if i==1{(&c[2],&c[1])}else{(&c[1],&c[2])};
                if !matches!(name,"this"|"self"){types.insert(name.into(),(ty.into(),Source::Parameter));}
                break
            }
        }
    }
}

pub(in crate::edges) struct Shadow {
    pub range: std::ops::Range<usize>,
    pub ty: String,
    pub source: Source,
}
pub(in crate::edges) type Shadows = HashMap<String, Vec<Shadow>>;

pub(super) struct Variables {
    pub fields: Types,
    pub methods: Types,
    pub shadows: Shadows,
    // Kotlin class properties, own and inherited, the nearest owner first;
    // an empty type when the declaration names none.
    pub properties: Types,
}
impl Variables {
    pub(super) fn shadow_at(&self, name: &str, pos: usize) -> Option<(&str, Source)> {
        self.shadows
            .get(name)?
            .iter()
            .rev()
            .find(|s| s.range.contains(&pos))
            .map(|s| (s.ty.as_str(), s.source))
    }

    pub(super) fn infer(index: &Index<'_>, from: &Symbol, block: &str) -> Self {
        let (fields, local) = field_types(from, block);
        let mut methods = fields.clone();
        let mut shadows = HashMap::new();
        if from.language == "C++" {
            let args = strip_generics(&from.signature);
            for c in re!(
                r"(?:\(|,)\s*(?:const\s+)?(?:\w+::)*([A-Za-z_]\w*)\s*(?:const\s*)?[*&]+\s*(\w+)\b"
            )
            .captures_iter(&args)
            {
                methods.insert(c[2].into(), (c[1].into(), Source::Parameter));
            }
        }
        if from.language == "Objective-C" {
            for c in re!(r":\s*\(\s*([A-Z]\w*)\s*\*\s*\)\s*(\w+)").captures_iter(&from.signature) {
                methods.insert(c[2].into(), (c[1].into(), Source::Parameter));
            }
            shadows = objc_locals(block);
        }
        if from.language == "Rust" {
            let mut annotations = Annotations::default();
            for c in re!(r"\b(?:let\s+(?:mut\s+)?)?([a-z_]\w*)\s*(?::[^=\n]+)?=\s*(?:(?:[A-Za-z_]\w*)::)*([A-Z]\w*)::[A-Za-z_]\w*(?:\s*::\s*<[^>\n]*>)?\s*\(").captures_iter(block){
                annotations.record(&c[1], &c[2]);
            }
            for (name, ty) in annotations.finish() {
                methods.entry(name).or_insert((ty, Source::Local));
            }
        }
        if from.language == "PHP" {
            if let Some(returns) = index.returns.get(from.file_path.as_str()) {
                for c in re!(r"\$([A-Za-z_]\w*)\s*=\s*\$this\s*->\s*([A-Za-z_]\w*)\s*\(")
                    .captures_iter(block)
                {
                    if let Some(t) = returns.get(&c[2]).and_then(|v| v.first()) {
                        methods
                            .entry(c[1].into())
                            .or_insert((t.clone(), Source::Factory));
                    }
                }
            }
        }
        if from.language == "Java" {
            let mut annotations = Annotations::default();
            for c in re!(r"(?m)(?:^|[;{}])\s*(?:final\s+)?([A-Z]\w*(?:\.[A-Z]\w*)*(?:<[^<>;={}]*>)?(?:\[\])?)\s+([a-z_$][\w$]*)\s*[=;]").captures_iter(block){
                annotations.record(&c[2], c[1].trim_end_matches("[]"));
            }
            for (name, ty) in annotations.finish() {
                methods.entry(name).or_insert((ty, Source::Local));
            }
        }
        let has_fields = index.fields.contains_key(from.container_id.as_str());
        if from.language == "C++" || from.language == "Java" && has_fields {
            shadows = super::super::full_c::scoped_locals(
                block,
                &mut methods,
                &from.language,
                has_fields
                    || index.properties.contains_key(from.file_path.as_str())
                    || from
                        .cpp
                        .as_ref()
                        .is_some_and(|cpp| cpp.definition_name.contains("::")),
            );
        }
        if from.language == "Ruby" {
            let mut annotations = Annotations::default();
            for c in re!(r"\b([a-z_]\w*)\s*=\s*(?:[A-Z]\w*::)*([A-Z]\w*)\s*\.\s*new\b")
                .captures_iter(block)
            {
                annotations.record(&c[1], &c[2]);
            }
            for (name, ty) in annotations.finish() {
                if !local.contains_key(&name) {
                    methods.insert(name, (ty, Source::Local));
                }
            }
        }
        if from.language == "TypeScript" {
            let mut annotations = Annotations::default();
            for pat in [
                re!(
                    r"\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*[!?]?\s*:\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?(?:<[^>\n]*>)?)"
                ),
                re!(
                    r"\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*inject\s*(?:<[^>\n]*>)?\(\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\b"
                ),
            ] {
                for c in pat.captures_iter(block) {
                    annotations.record(&c[1], &c[2]);
                }
            }
            for (name, ty) in annotations.finish() {
                if !local.contains_key(&name) {
                    methods.insert(name, (ty, Source::Local));
                }
            }
        }
        if let Some(returns) = index.returns.get(from.file_path.as_str()) {
            for c in re!(r"([A-Za-z_$][\w$]*)\s*(?::[^=\n]+)?\s*(?::=|=)\s*(?:await\s+)?([A-Za-z_$][\w$]*)\s*\(").captures_iter(block){
                let name=receiver_name(&from.language, &c[1]);
                let factory=receiver_name(&from.language, &c[2]);
                if factory=="new"||factory.starts_with(char::is_uppercase){continue}
                if let Some(ty)=returns.get(factory).and_then(|v|v.first()){
                    if matches!(from.language.as_str(), "C++" | "Java") {
                        if let Some(shadow) = shadows.get_mut(name).and_then(|locals| locals.iter_mut().rev().find(|s| s.range.contains(&c.get(1).unwrap().start()))) {
                            if shadow.ty.is_empty() && shadow.range.start == c.get(1).unwrap().start() {
                                shadow.ty.clone_from(ty);
                                shadow.source = Source::Factory;
                            }
                            continue;
                        }
                    }
                    // `v = 合计()` may also have read the call as a constructor of
                    // a type named after the function; the function's result wins.
                    methods.entry(name.into()).and_modify(|v|{if v.0==factory{v.0.clone_from(ty);}v.1=Source::Factory}).or_insert((ty.clone(),Source::Factory));
                }
            }
        }
        Self {
            fields,
            methods,
            shadows,
            properties: Types::new(),
        }
    }
}

// Objective-C message sends can use the same receiver spelling before,
// inside and after a nested compound statement. Keep declarations in source
// order so shadow_at finds the innermost binding visible at the message.
fn objc_locals(block: &str) -> Shadows {
    let mut shadows = Shadows::new();
    let mut scopes = Vec::<Vec<(&str, usize)>>::new();
    let declaration = re!(r"\b(?:([A-Z]\w*)\s*\*\s*|id\s+)([A-Za-z_]\w*)\b");
    // A block parameter, loop variable or caught exception belongs
    // to the following body. Consume its header with the opening brace.
    let tokens = re!(r"(?x)
        [{}]
        | (?: \^ \s* (?: \w+ \s* \*? \s* )? | @catch | \bfor )
          \s* \( [^{}()]* \) \s* \{
        | \b (?: [A-Z]\w* \s* \* \s* | id \s+ ) [A-Za-z_]\w* \s* [,;=]
    ");
    for token in tokens.find_iter(block) {
        if token.as_str() == "}" {
            for (name, index) in scopes.pop().unwrap_or_default() {
                shadows.get_mut(name).unwrap()[index].range.end = token.start();
            }
            continue;
        }
        let opens = token.as_str().ends_with('{');
        if opens {
            scopes.push(vec![]);
            if token.as_str() == "{" {
                continue;
            }
        }
        let Some(scope) = scopes.last_mut() else {
            continue;
        };
        for c in declaration.captures_iter(token.as_str()) {
            let name = c.get(2).unwrap();
            let entries = shadows.entry(name.as_str().to_owned()).or_default();
            scope.push((name.as_str(), entries.len()));
            let start = if opens {
                token.end()
            } else {
                token.start() + name.end()
            };
            entries.push(Shadow {
                range: start..block.len(),
                ty: c.get(1).map_or("", |ty| ty.as_str()).to_owned(),
                source: Source::Local,
            });
        }
    }
    shadows
}

// A dollar sign is part of a JS identifier, including in TypeScript
// and Vue. Other frontends use the sigil-free variable spelling.
pub(super) fn receiver_name<'a>(language: &str, name: &'a str) -> &'a str {
    if js(language) {
        name
    } else {
        name.trim_start_matches('$')
    }
}

pub(in crate::edges) fn field_types(
    from: &Symbol,
    block: &str,
) -> (Types, HashMap<String, String>) {
    let mut fields = Types::new();
    parameter_types(&from.signature, &mut fields);
    let mut local = HashMap::new();
    // Keep PHP namespace paths intact until lookup in the declaring scope.
    // Scanning a dotted-name pattern first would also bind a partial prefix.
    let constructor = if from.language == "PHP" {
        re!(r"\$([A-Za-z_]\w*)\s*=\s*(?i:new)\s+(\\?(?:[A-Za-z_]\w*\\)*[A-Za-z_]\w*)\s*[(;]")
    } else {
        re!(r"([A-Za-z_$][\w$]*)\s*:?=\s*new\s+([A-Za-z_]\w*(?:\.[A-Z]\w*)*)")
    };
    for c in constructor.captures_iter(block) {
        local.insert(
            receiver_name(&from.language, &c[1]).to_owned(),
            c[2].to_owned(),
        );
    }
    // Python constructor bindings come from the syntax walker. A
    // keyword argument is not an assignment, even at a line boundary.
    if from.language != "Python" {
        for c in
            re!(r"([A-Za-z_$][\w$]*)\s*:?=\s*&?([A-Z][A-Za-z0-9_]*)\s*[({]").captures_iter(block)
        {
            local
                .entry(receiver_name(&from.language, &c[1]).to_owned())
                .or_insert_with(|| c[2].to_owned());
        }
    }
    for pat in [
        re!(r"\bout\s+([A-Z][A-Za-z0-9_]*)(?:<[^;()<>]*>)?\s*\??\s+([A-Za-z_]\w*)\b"),
        re!(r"\b([A-Z][A-Za-z0-9_]*)(?:<[^;()<>]*>)?\?\s+([A-Za-z_]\w*)\s*[;=]"),
    ] {
        for c in pat.captures_iter(block) {
            local
                .entry(c[2].to_owned())
                .or_insert_with(|| c[1].to_owned());
        }
    }
    // Nested definition headers execute in the enclosing function.
    // The body still inherits the types of its own parameter defaults.
    if from.language == "Python" {
        let signature = crate::edges::python::mask(&from.signature);
        if let Some((_, mut params)) = signature.split_once('(') {
            // A keyword argument inside another default is not a parameter.
            while !params.is_empty() {
                let end = routes::delimiter(params, ',').unwrap_or(params.len());
                if let Some(c) =
                    re!(r"^\s*([A-Za-z_]\w*)\s*=\s*([A-Z]\w*)\s*\(").captures(&params[..end])
                {
                    local
                        .entry(c[1].to_owned())
                        .or_insert_with(|| c[2].to_owned());
                }
                if end == params.len() {
                    break;
                }
                params = &params[end + 1..];
            }
        }
    }
    fields.extend(
        local
            .iter()
            .map(|(k, v)| (k.clone(), (v.clone(), Source::Local))),
    );
    (fields, local)
}
