use super::*;

pub(super) struct Base<'a> {
    from: &'a Symbol,
    to: Option<&'a Symbol>,
    name: String,
    extends: bool,
    confidence: f64,
}

pub(super) fn strip_generics(text: &str) -> String {
    let mut depth = 0usize;
    text.chars()
        .filter(|ch| match ch {
            '<' => {
                depth += 1;
                false
            }
            '>' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}
pub(super) fn last_segment(text: &str) -> &str {
    text.trim()
        .trim_end_matches('{')
        .trim()
        .rsplit(['.', ':', '\\'])
        .next()
        .unwrap_or("")
        .trim()
}
fn bases(symbol: &Symbol) -> Vec<(String, bool)> {
    let mut out = vec![];
    let lang = symbol.language.as_str();
    let mut add = |part: &str, extends: bool| {
        for item in part.split(',') {
            if lang == "Python" && item.contains('=') {
                continue;
            }
            let name = last_segment(item);
            if re!(r"^[A-Za-z_][A-Za-z_0-9]*$").is_match(name) {
                let interface = lang == "C#"
                    && name.starts_with('I')
                    && name.as_bytes().get(1).is_some_and(u8::is_ascii_uppercase);
                out.push((name.to_owned(), extends && !interface));
            }
        }
    };
    match lang {
        "Java" | "Groovy" | "TypeScript" | "JavaScript" | "Vue" | "PHP" => {
            let signature = strip_generics(&symbol.signature);
            if let Some(c) = re!(r"(?is)\bextends\b(.*?)(?:\bimplements\b|$)").captures(&signature)
            {
                add(&c[1], true)
            }
            if let Some(c) = re!(r"(?is)\bimplements\b(.*)$").captures(&signature) {
                add(&c[1], false)
            }
        }
        "Kotlin" => {
            // Constructor parameter annotations also contain colons. Only
            // the top-level colon introduces the delegation list.
            let signature = strip_generics(&symbol.signature);
            if let Some(pos) = routes::delimiter(&signature, ':') {
                if let Some((parent, _)) = signature[pos + 1..].split_once('(') {
                    // Interfaces may precede the one superclass constructor.
                    if let Some(ty) = parent.rsplit(',').next() {
                        add(ty, true);
                    }
                }
            }
        }
        "C#" => {
            let signature = strip_generics(&symbol.signature);
            if let Some((_, tail)) = signature.split(" where ").next().unwrap().split_once(':') {
                add(tail, true)
            }
        }
        "Python" => {
            if let Some(c) = re!(r"\(([^)]*)\)").captures(&symbol.signature) {
                add(&strip_generics(&c[1]), true)
            }
        }
        _ => {}
    }
    out
}
/// Rust records trait implementations on impl blocks. Production resolves
/// those after the declaration pass and uses them solely for inheritance
/// relations and overrides, not for explicit receiver resolution.
fn rust_bases(file: &File) -> Vec<(&Symbol, String, bool, f64)> {
    let source = String::from_utf8_lossy(&file.content);
    let mut types = HashMap::new();
    for s in file.symbols.iter().filter(|s| is_type(s)) {
        types.entry(s.name.as_str()).or_insert(s);
    }
    let mut out = Vec::new();
    for c in re!(r"\bimpl\b(?:\s*<[^>]*>)?\s+([A-Za-z_][\w:]*)(?:<[^>]*>)?\s+for\s+([A-Za-z_]\w*)")
        .captures_iter(&source)
    {
        let name = last_segment(&c[1]);
        if let Some(&from) = types.get(&c[2]).filter(|_| !name.is_empty()) {
            out.push((from, name.to_owned(), false, 0.9))
        }
    }
    for c in re!(r"\btrait\s+([A-Za-z_]\w*)(?:<[^>]*>)?\s*:\s*([^{\n]+)").captures_iter(&source) {
        let Some(&from) = types.get(&c[1]) else {
            continue;
        };
        for name in strip_generics(&c[2]).split(',').map(last_segment) {
            if re!(r"^[A-Za-z_][A-Za-z_0-9]*$").is_match(name) {
                out.push((from, name.to_owned(), true, 0.85));
            }
        }
    }
    out
}

fn php_returns(source: &str) -> HashMap<&str, String> {
    let mut out = HashMap::new();
    for c in re!(r"(?s)/\*\*(.*?)\*/\s*(?:(?:abstract|final|public|protected|private|static)\s+)*function\s+&?([A-Za-z_]\w*)\s*\(").captures_iter(source) {
        let Some(tag)=re!(r"@return\s+([\\\w|]+)").captures(&c[1]) else{continue};
        for ty in tag[1].split('|').map(last_segment){
            if !ty.as_bytes().first().is_some_and(u8::is_ascii_uppercase) || matches!(ty.to_ascii_lowercase().as_str(),
                "array"|"bool"|"boolean"|"callable"|"false"|"float"|"int"|"integer"|"iterable"|"mixed"|"never"|"null"|"object"|"resource"|"self"|"static"|"string"|"true"|"void"|"this"){continue}
            out.entry(c.get(2).unwrap().as_str()).or_insert_with(||ty.into());
            break;
        }
    }
    out
}
impl<'a> Index<'a> {
    // Namespace transitions use source offsets because C++ free-function
    // symbols have unqualified names, including in reopened namespaces.
    pub(super) fn cpp_namespace(&self, path: &str, offset: usize) -> &str {
        let Some(scopes) = self.cpp_namespaces.get(path) else {
            return "";
        };
        let count = scopes.partition_point(|(pos, _)| *pos <= offset);
        scopes[..count].last().map_or("", |(_, name)| name)
    }

    // Resolve extern declarations from the translation unit and directly
    // included local headers. A plain .h with just an extern may be C.
    fn cpp_externs(&mut self, inv: &'a Inventory) {
        fn record(vars: &mut HashMap<String, String>, key: String, ty: &str) {
            let value = vars.entry(key).or_insert_with(|| ty.to_owned());
            // Preserve ambiguity so it cannot fall back to an outer scope.
            if value != ty {
                value.clear();
            }
        }

        let mut declared = HashMap::new();
        let mut includes = Vec::new();
        let tokens = re!(r"(?mx)
            \bnamespace\b\s*((?:\w+(?:\s*::\s*\w+)*)?)\s*\{
            |\bextern\s+(?:const\s+)?([A-Z]\w*)\s+[*&]?\s*(\w+)\s*;
            |\bextern\s*\{
            |^[\x20\t]*\#[\x20\t]*include\b
            |[{}]");
        'files: for file in inv
            .files
            .iter()
            .filter(|f| matches!(f.language.as_str(), "C++" | "C"))
        {
            let source = String::from_utf8_lossy(&file.content);
            if !source.contains("extern") && !source.contains("include") {
                continue;
            }
            let masked = resolver::masked(&source);
            let mut vars = HashMap::new();
            let mut local_includes = Vec::new();
            let mut scope = String::new();
            let mut scopes = Vec::new();
            let mut braces = Vec::new();
            let mut local_depth = 0;
            for c in tokens.captures_iter(&masked) {
                let token = c.get(0).unwrap();
                if let Some(namespace) = c.get(1) {
                    // Bound cloned paths even for malformed deeply nested
                    // input. Discard partial facts rather than leaking scope.
                    let segment = if namespace.is_empty() {
                        "<anonymous>"
                    } else {
                        namespace.as_str()
                    };
                    if braces.len() >= 64 || scope.len() + segment.len() + 2 > 1024 {
                        continue 'files;
                    }
                    braces.push(Some(scope.len()));
                    for part in segment.split("::") {
                        scope.push_str(part.trim());
                        scope.push_str("::");
                    }
                    scopes.push((token.end(), scope.clone()));
                } else if token.as_str() == "{" {
                    // Function and class bodies are not file-wide declarations.
                    braces.push(None);
                    local_depth += 1;
                } else if token.as_str() == "}" {
                    match braces.pop() {
                        Some(Some(len)) if len < scope.len() => {
                            scope.truncate(len);
                            scopes.push((token.end(), scope.clone()));
                        }
                        Some(None) => local_depth -= 1,
                        _ => {}
                    }
                } else if token.as_str().ends_with('{') {
                    // A language linkage block does not introduce a scope.
                    braces.push(Some(scope.len()));
                } else if local_depth == 0 {
                    if let Some(ty) = c.get(2) {
                        record(&mut vars, format!("{scope}{}", &c[3]), ty.as_str());
                    } else if file.language == "C++" {
                        let line = source[token.start()..].lines().next().unwrap_or_default();
                        if let Some(c) = re!(r#"^\s*#\s*include\s*[<"]([^>"]+)[>"]"#).captures(line)
                        {
                            local_includes.push((
                                file.path.as_str(),
                                scope.clone(),
                                modules::clean(directory(&file.path), &c[1]),
                                c[1].to_owned(),
                            ));
                        }
                    }
                }
            }
            includes.extend(local_includes);
            if !vars.is_empty() {
                declared.insert(file.path.as_str(), vars);
            }
            if !scopes.is_empty() {
                self.cpp_namespaces.insert(&file.path, scopes);
            }
        }
        for (path, scope, relative, root) in includes {
            let Some(vars) = declared
                .get(relative.as_str())
                .or_else(|| declared.get(root.as_str()))
            else {
                continue;
            };
            let visible = self.properties.entry(path).or_default();
            for (name, ty) in vars {
                record(visible, format!("{scope}{name}"), ty);
            }
        }
        for (path, vars) in declared {
            let visible = self.properties.entry(path).or_default();
            for (name, ty) in vars {
                record(visible, name, &ty);
            }
        }
    }

    pub(in crate::edges) fn new(
        inv: &'a Inventory,
        vue: &vue::Vue<'a>,
        failures: &mut Vec<Diagnostic>,
    ) -> Self {
        let mut index = Self::default();
        index.cpp_externs(inv);
        let mut ambiguous = HashSet::new();
        let mut types: ByName<'a> = HashMap::new();
        let files = inv
            .files
            .iter()
            .filter(|f| f.language == "C++" || (f.language != "Go" && scans(&f.language)));
        for file in files.clone() {
            if !file.skip {
                index
                    .declared
                    .collect(file, inv.scope_timeout.as_ref(), failures);
            }
            if file.language == "Swift" && !file.skip {
                let (props, cases) = receivers::swift_annotations(file);
                index.properties.insert(&file.path, props);
                index.swift_cases.insert(&file.path, cases);
            }
            if file.language == "TypeScript" && !file.skip {
                let properties = variables::properties(file);
                if !properties.is_empty() {
                    index.properties.insert(&file.path, properties);
                }
            }
            for s in &file.symbols {
                if s.language == "Swift" && s.kind == "field" {
                    index.swift_fields.entry(&s.name).or_default().push(s);
                }
                if is_type(s) {
                    types.entry(&s.name).or_default().push(s);
                } else {
                    if !matches!(s.kind.as_str(), "function" | "method" | "field") {
                        // Imported receiver members can also bind exported
                        // variables, which the bare-name index excludes.
                        index.other_named.entry(&s.name).or_default().push(s);
                    }
                    let returns = signature::returns(s);
                    if !returns.is_empty() {
                        index
                            .returns
                            .entry(&s.file_path)
                            .or_default()
                            .entry(&s.name)
                            .or_default()
                            .extend(returns);
                    }
                }
                if s.container_id.is_empty() {
                    continue;
                }
                if s.kind == "method" {
                    let methods = index.methods.entry(&s.container_id).or_default();
                    if s.language == "C++" {
                        let key = (s.container_id.as_str(), s.name.as_str());
                        if ambiguous.contains(&key) {
                            continue;
                        }
                        // A name-only index cannot distinguish overloaded members.
                        if methods.get(s.name.as_str()).is_some_and(|other| {
                            normalize(&s.signature) != normalize(&other.signature)
                        }) {
                            methods.remove(s.name.as_str());
                            ambiguous.insert(key);
                            continue;
                        }
                    }
                    let method = methods.entry(&s.name).or_insert(s);
                    if method.bodyless && !s.bodyless {
                        *method = s
                    }
                } else if s.kind == "field" {
                    index
                        .fields
                        .entry(&s.container_id)
                        .or_default()
                        .insert(&s.name, s);
                }
            }
        }
        vue.merge(&mut index.methods);
        for file in files {
            if file.language == "Vue" {
                for s in &file.symbols {
                    if let Some(parent) = vue.base(s) {
                        index.overrides.push((&s.id, parent));
                    }
                }
            }
            if file.language == "PHP" {
                if let Ok(source) = std::str::from_utf8(&file.content) {
                    index
                        .php_properties
                        .insert(&file.path, receivers::php_properties(source));
                    for (name, ty) in php_returns(source) {
                        index
                            .returns
                            .entry(&file.path)
                            .or_default()
                            .entry(name)
                            .or_default()
                            .push(ty);
                    }
                }
            }
            let mut edges = if file.language == "Rust" {
                rust_bases(file)
            } else {
                Vec::new()
            };
            for from in file.symbols.iter().filter(|s| is_type(s)) {
                // Count even unresolved bases: a missing mixin can change
                // the method-resolution order of otherwise known classes.
                if from.language == "Python"
                    && from
                        .signature
                        .split_once('(')
                        .and_then(|(_, tail)| tail.rsplit_once(')'))
                        .is_some_and(|(bases, _)| {
                            bases
                                .split(',')
                                .filter(|s| !s.trim().is_empty() && !s.contains('='))
                                .nth(1)
                                .is_some()
                        })
                {
                    index.python_multiple_bases.insert(&from.id);
                }
                let confidence = if from.language == "C#" { 0.7 } else { 0.9 };
                edges.extend(
                    bases(from)
                        .into_iter()
                        .map(|(name, extends)| (from, name, extends, confidence)),
                );
            }
            for (from, name, extends, confidence) in edges {
                let pool = types.get(name.as_str()).map_or(&[][..], Vec::as_slice);
                let to = pool
                    .iter()
                    .copied()
                    .find(|s| s.file_path == from.file_path)
                    .filter(|s| s.id != from.id)
                    .or_else(|| {
                        pool.iter()
                            .copied()
                            .find(|s| compatible(&from.language, &s.language))
                            .filter(|s| s.id != from.id)
                    });
                // Kotlin only needs the superclass for super.method(). Do
                // not expose delegation as inheritance or override records.
                if from.language == "Kotlin" {
                    if let Some(to) = to.filter(|s| s.kind == "class") {
                        index.parent.entry(&from.id).or_insert(&to.id);
                    }
                    continue;
                }
                if let Some(to) = to {
                    if from.language != "Rust" {
                        if extends {
                            index.parent.entry(&from.id).or_insert(&to.id);
                        }
                        index.children.entry(&to.id).or_default().push(&from.id);
                    }
                    if !file.skip {
                        index.overrides.push((&from.id, &to.id));
                    }
                }
                index.bases.entry(&file.path).or_default().push(Base {
                    from,
                    to,
                    name,
                    extends,
                    confidence,
                });
            }
        }
        index
    }

    pub(in crate::edges) fn finish(&self, emit: &mut dyn FnMut(Relation)) {
        for &(child, parent) in &self.overrides {
            let (Some(methods), Some(inherited)) =
                (self.methods.get(child), self.methods.get(parent))
            else {
                continue;
            };
            let mut names: Vec<_> = methods.keys().copied().collect();
            names.sort_unstable();
            for name in names {
                let Some(to) = inherited.get(name) else {
                    continue;
                };
                let from = methods[name];
                if from.id == to.id {
                    continue;
                }
                let mut r = resolved_call(
                    from,
                    to,
                    0.85,
                    "method shares a name with a method on a resolved supertype",
                    "module",
                    "exact",
                );
                r.kind = "OVERRIDES".into();
                evidence(&mut r, from, "method_declaration", name);
                emit(r)
            }
        }
    }
    pub(in crate::edges) fn inheritance(&self, calls: &Calls<'_>, emit: &mut dyn FnMut(Relation)) {
        for base in self
            .bases
            .get(calls.source.path.as_str())
            .into_iter()
            .flatten()
        {
            let from = base.from;
            let kinds: &[&str] = if base.extends {
                &["EXTENDS", "INHERITS"]
            } else {
                &["IMPLEMENTS"]
            };
            let (id, kind, scope, confidence) = match base.to {
                Some(s) if s.file_path == from.file_path => {
                    (s.id.clone(), "symbol", "file", base.confidence)
                }
                Some(s) => (s.id.clone(), "symbol", "module", base.confidence.min(0.85)),
                None => (
                    format!("external:type:{}", base.name),
                    "external",
                    "external",
                    base.confidence.min(0.8),
                ),
            };
            for &relation in kinds {
                let mut r = Relation {
                    from_id: from.id.clone(),
                    to_id: id.clone(),
                    kind: relation.into(),
                    confidence,
                    reason: format!(
                        "{relation} {}",
                        if scope == "file" {
                            "resolved to local type declaration"
                        } else {
                            "matched a type by name"
                        }
                    ),
                    relation_scope: scope.into(),
                    resolution: if scope == "file" {
                        "exact"
                    } else {
                        "name_only"
                    }
                    .into(),
                    target_kind: kind.into(),
                    ..Default::default()
                };
                evidence(&mut r, from, "type_declaration", &base.name);
                emit(r)
            }
        }
        self.mixins(calls, emit);
    }

    fn mixins(&self, calls: &Calls<'_>, emit: &mut dyn FnMut(Relation)) {
        let file = calls.source;
        let pattern = match file.language.as_str() {
            "Ruby" => re!(
                r"^[ \t]*(?:include|prepend|extend)[ \t]+([A-Z][\w:]*(?:[ \t]*,[ \t]*[A-Z][\w:]*)*)[ \t]*(?:#.*)?$"
            ),
            "PHP" => re!(
                r"^[ \t]*use[ \t]+([A-Za-z_\\][\w\\]*(?:[ \t]*,[ \t]*[A-Za-z_\\][\w\\]*)*)[ \t]*[;{]"
            ),
            _ => return,
        };
        let source = String::from_utf8_lossy(&file.content);
        let lines = source.split('\n').collect::<Vec<_>>();
        let types = file.symbols.iter().filter(|s| is_type(s));
        for anchor in types.clone() {
            let start = anchor.start_line.saturating_sub(1);
            let Some(body) = lines.get(start..anchor.end_line.min(lines.len())) else {
                continue;
            };
            let mut seen = HashSet::new();
            for (offset, line) in body.iter().enumerate() {
                let Some(names) = pattern.captures(line) else {
                    continue;
                };
                // A nested type owns its own trait uses and includes.
                let at = start + offset + 1;
                if types.clone().any(|t| {
                    t.start_line > anchor.start_line
                        && t.end_line <= anchor.end_line
                        && (t.start_line..=t.end_line).contains(&at)
                }) {
                    continue;
                }
                for name in names.get(1).unwrap().as_str().split(',').map(last_segment) {
                    if name.is_empty() || !seen.insert(name) {
                        continue;
                    }
                    let to = file
                        .symbols
                        .iter()
                        .chain(calls.global.get(name).into_iter().flatten().copied())
                        .chain(self.other_named.get(name).into_iter().flatten().copied())
                        .find(|t| {
                            t.language == anchor.language
                                && t.id != anchor.id
                                && t.name == name
                                && (is_type(t) || t.kind == "module")
                        });
                    let local = to.is_some_and(|t| t.file_path == file.path);
                    let mut r = Relation {
                        from_id: anchor.id.clone(),
                        to_id: to.map_or_else(|| format!("external:type:{name}"), |t| t.id.clone()),
                        kind: "INHERITS".into(),
                        confidence: if to.is_some() { 0.85 } else { 0.8 },
                        reason: if local {
                            "INHERITS resolved to local type declaration"
                        } else {
                            "INHERITS matched a type by name"
                        }
                        .into(),
                        relation_scope: if local {
                            "file"
                        } else if to.is_some() {
                            "module"
                        } else {
                            "external"
                        }
                        .into(),
                        resolution: if local { "exact" } else { "name_only" }.into(),
                        target_kind: if to.is_some() { "symbol" } else { "external" }.into(),
                        ..Default::default()
                    };
                    evidence(&mut r, anchor, "mixin_declaration", name);
                    emit(r);
                }
            }
        }
    }
}
