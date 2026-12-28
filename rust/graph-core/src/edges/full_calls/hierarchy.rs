use super::*;

pub(super) struct Base<'a> {
    from: &'a Symbol,
    to: Option<&'a Symbol>,
    name: String,
    /// `None` when no declaration settles EXTENDS or IMPLEMENTS.
    extends: Option<bool>,
    confidence: f64,
}

pub(in crate::edges) fn strip_generics(text: &str) -> String {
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
pub(in crate::edges) fn has_bases(file: &File) -> bool {
    matches!(file.language.as_str(), "Python" | "TypeScript")
        && file
            .symbols
            .iter()
            .any(|s| is_type(s) && !bases(s, &file.content, false).is_empty())
}

/// The last name of each base `symbol` declares, also one the hierarchy
/// leaves out because it is the symbol's own name. A base whose name cannot
/// be read is an empty string.
pub(in crate::edges) fn declared_bases(symbol: &Symbol, content: &[u8]) -> Vec<String> {
    bases(symbol, content, true)
        .into_iter()
        .map(|(spelling, _)| last_segment(&strip_generics(&spelling)).to_owned())
        .collect()
}

/// `declared_bases` of a Scala header: the parents after `extends`, which
/// `with` and, in Scala 3, a comma separate, up to a `derives` clause.
pub(in crate::edges) fn scala_parents(signature: &str) -> Vec<String> {
    let header = nominal::header(signature, false);
    let Some(at) = re!(r"\bextends\b").find(&header) else {
        return vec![];
    };
    let (parents, body) = header[at.end()..]
        .split_once('{')
        .map_or((&header[at.end()..], false), |(parents, _)| (parents, true));
    if parents.trim().is_empty() && body {
        // Early definitions stand before the parents.
        return vec![String::new()];
    }
    let parents = re!(r"\bderives\b").split(parents).next().unwrap_or("");
    re!(r",|\bwith\b")
        .split(parents)
        .map(|item| item.trim().trim_end_matches(':').trim_end())
        .filter(|item| !item.is_empty())
        .map(|item| match last_segment(item) {
            name if re!(r"^[\p{L}_][\w$]*$").is_match(name) => name.to_owned(),
            _ => String::new(),
        })
        .collect()
}

// `own` also returns what the hierarchy does not record: a base with the
// symbol's own last name, and an empty spelling for one that is no name.
fn bases(symbol: &Symbol, content: &[u8], own: bool) -> Vec<(String, Option<bool>)> {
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
                    && crate::unicode::capitalised(&name[1..]);
                let spelling = item.trim().trim_end_matches('{').trim();
                // Compare qualified names by component even when the source
                // leaves whitespace around a dot, as in Java's Outer . Base.
                let spelling = re!(r"\s*\.\s*").replace_all(spelling, ".").into_owned();
                out.push((spelling, Some(extends && !interface)));
            } else if own && !item.trim().is_empty() {
                out.push((String::new(), None));
            }
        }
    };
    match lang {
        // Java headers come from the shared reader, which ends each clause
        // at `permits` and skips annotations, over the header as written.
        "Java" => {
            let header = java_header::java_header_source(content, symbol);
            if let Some(class) = java_header::java_class_header(header)
                .classes
                .into_iter()
                .next()
            {
                add(&class.extends.join(","), true);
                add(&class.implements.join(","), false);
            }
        }
        "Groovy" | "TypeScript" | "JavaScript" | "Vue" | "PHP" => {
            let signature = strip_generics(&symbol.signature);
            if let Some(c) = re!(r"(?is)\bextends\b(.*?)(?:\bimplements\b|$)").captures(&signature)
            {
                if lang == "TypeScript" && signature.starts_with("class extends ") {
                    // An anonymous mixin extends its factory parameter. The
                    // concrete base is known at the application site below.
                    return out;
                }
                if lang == "TypeScript" && c[1].contains('(') && !c[1].contains(',') {
                    // Each unary mixin application contributes a base.
                    let mut tail = c[1].trim();
                    while let Some((factory, arg)) = tail.split_once('(') {
                        let Some(inner) = arg.strip_suffix(')') else {
                            break;
                        };
                        add(factory, true);
                        tail = inner.trim();
                    }
                    if !tail.contains(',') {
                        add(tail, true);
                    }
                } else {
                    add(&c[1], true)
                }
            }
            if let Some(c) = re!(r"(?is)\bimplements\b(.*)$").captures(&signature) {
                add(&c[1], false)
            }
        }
        "C#" => {
            // Without its argument lists: a primary constructor's before the
            // colon, and the base's (`class C(int x) : Base(x), I`).
            let signature = nominal::header(&symbol.signature, false);
            if let Some((_, tail)) = signature.split(" where ").next().unwrap().split_once(':') {
                add(tail, true)
            }
        }
        "Python" => {
            if let Some(c) = re!(r"\(([^)]*)\)").captures(&symbol.signature) {
                add(&strip_generics(&c[1]), true)
            }
        }
        _ => return nominal::bases(symbol, own),
    }
    out
}
/// A receiver of this type dispatches to an implementation chosen at run
/// time, so calls through it may reach any implementing method.
fn interface_type(symbol: &Symbol) -> bool {
    match symbol.language.as_str() {
        "Java" | "Kotlin" | "C#" | "TypeScript" => symbol.kind == "interface",
        "Python" => re!(r"\(([^)]*)\)")
            .captures(&symbol.signature)
            .is_some_and(|c| {
                c[1].split(',').any(|base| {
                    let base = base.trim();
                    re!(r"^(?:typing\.|typing_extensions\.|abc\.)?(?:Protocol|ABC)(?:\[.*)?$")
                        .is_match(base)
                        || re!(r"^metaclass\s*=\s*(?:abc\.)?ABCMeta$").is_match(base)
                })
            }),
        _ => false,
    }
}

/// Rust records trait implementations on impl blocks. Production resolves
/// those after the declaration pass and uses them solely for inheritance
/// relations and overrides, not for explicit receiver resolution.
fn rust_bases(file: &File) -> Vec<(&Symbol, String, Option<bool>, f64)> {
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
            out.push((from, name.to_owned(), Some(false), 0.9))
        }
    }
    for c in re!(r"\btrait\s+([A-Za-z_]\w*)(?:<[^>]*>)?\s*:\s*([^{\n]+)").captures_iter(&source) {
        let Some(&from) = types.get(&c[1]) else {
            continue;
        };
        for name in strip_generics(&c[2]).split(',').map(last_segment) {
            if re!(r"^[A-Za-z_][A-Za-z_0-9]*$").is_match(name) {
                out.push((from, name.to_owned(), Some(true), 0.85));
            }
        }
    }
    out
}

fn php_returns(source: &str) -> HashMap<&str, String> {
    let mut out = HashMap::new();
    for c in re!(r"(?s)/\*\*(.*?)\*/\s*(?:(?:abstract|final|public|protected|private|static)\s+)*function\s+&?([A-Za-z_]\w*)\s*\(").captures_iter(source) {
        let Some(tag)=re!(r"@return\s+([\\\w|]+)").captures(&c[1]) else{continue};
        for spelling in tag[1].split('|'){
            let ty = last_segment(spelling);
            if !crate::unicode::capitalised(ty) || matches!(ty.to_ascii_lowercase().as_str(),
                "array"|"bool"|"boolean"|"callable"|"false"|"float"|"int"|"integer"|"iterable"|"mixed"|"never"|"null"|"object"|"resource"|"self"|"static"|"string"|"true"|"void"|"this"){continue}
            out.entry(c.get(2).unwrap().as_str()).or_insert_with(||spelling.into());
            break;
        }
    }
    out
}
impl<'a> Index<'a> {
    // Extern variables can be outside any recorded declaration. Use their
    // source offsets to distinguish reopened C++ namespace blocks.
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

    pub(in crate::edges) fn new<'b>(
        inv: &'a Inventory,
        vue: &vue::Vue<'a>,
        modules: &modules::Modules<'a>,
        failures: &mut Vec<Diagnostic>,
        scope_failures: &std::cell::RefCell<std::collections::BTreeMap<String, Diagnostic>>,
        facts: &js_calls::FactsCache,
        bindings: impl Fn(&str) -> Option<&'b imports::Bindings<'b>>,
    ) -> Self {
        let type_imports = &modules.type_imports;
        let mut index = Self::default();
        let scala = receivers::scala::Parents::new(inv, type_imports);
        index.cpp_externs(inv);
        let mut ambiguous = HashSet::new();
        let without_const = std::cell::RefCell::new(HashSet::new());
        let mut aliases = js_calls::BaseFacts {
            aliases: js_calls::Aliases {
                modules,
                budget: inv.scope_timeout.as_ref(),
                reported: scope_failures,
                cache: facts,
                without_const: &without_const,
            },
            bindings: HashMap::new(),
        };
        let mut types: ByName<'a> = HashMap::new();
        let files = inv
            .files
            .iter()
            .filter(|f| f.language == "C++" || (f.language != "Go" && scans(&f.language)));
        for file in files.clone() {
            if !file.skip {
                index
                    .declared
                    .collect(file, type_imports, inv.scope_timeout.as_ref(), failures);
            }
            if file.language == "Ruby" && !file.skip {
                index
                    .ruby
                    .collect(file, inv.scope_timeout.as_ref(), failures);
            }
            if file.language == "Swift" && !file.skip {
                let (props, cases) = receivers::swift_annotations(file);
                index.properties.insert(&file.path, props);
                index.swift_cases.insert(&file.path, cases);
            }
            for s in modules.workspace_symbols(file) {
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
                // A Dart local function in a method has the class as its
                // container, yet no receiver reaches it.
                if s.container_id.is_empty() || s.local && s.language == "Dart" {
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
        let ruby_files = inv.files.iter().filter(|f| f.language == "Ruby");
        index.ruby.finish(ruby_files, failures);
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
                if interface_type(from) {
                    index.interfaces.insert(&from.id);
                }
                let confidence = if from.language == "C#" { 0.7 } else { 0.9 };
                let direct = if from.language == "Scala" {
                    scala.bases(from)
                } else {
                    bases(from, &file.content, false)
                };
                edges.extend(
                    direct
                        .into_iter()
                        .map(|(name, extends)| (from, name, extends, confidence)),
                );
            }
            if edges.is_empty() {
                continue;
            }
            let bindings = bindings(&file.path);
            use crate::syntax::python_scopes::{self, Binding};
            let source;
            let scoped = if file.language == "Python"
                && edges.iter().any(|(_, spelling, _, _)| {
                    spelling.contains('.') || bindings.is_some_and(|map| map.contains_key(spelling))
                }) {
                source = edge_source(file);
                python_scopes::base_bindings(
                    &source,
                    &file.symbols,
                    edges
                        .iter()
                        .map(|(s, spelling, _, _)| (s.relation_start(), spelling.as_str())),
                )
            } else {
                Vec::new()
            };
            for (i, (from, spelling, extends, confidence)) in edges.into_iter().enumerate() {
                let name = last_segment(&spelling).to_owned();
                let mut leaf = last_segment(type_imports.lookup_name(file, Some(from), &spelling));
                let root = spelling.split('.').next().unwrap();
                let mut binding = bindings.and_then(|b| b.get(root));
                let kotlin = from.language == "Kotlin";
                // `import a.Marker as M` declares M as Marker, unless a type
                // M nested in an enclosing declaration hides the import.
                if kotlin
                    && root == spelling
                    && type_imports
                        .kotlin_enclosing(
                            file,
                            from,
                            root,
                            types.get(root).into_iter().flatten().copied(),
                        )
                        .is_none()
                {
                    if let Some(imported) = type_imports.kotlin_imported_name(file, root) {
                        leaf = imported;
                    }
                }
                let mut local = None;
                let mut imported = None;
                if file.language == "Python" && (binding.is_some() || root != spelling) {
                    match scoped.get(i).copied().flatten() {
                        Some(visible @ (Binding::Import(_) | Binding::Module(_))) => {
                            imported = visible.imported_type(&spelling);
                            let Some((_, member)) = &imported else {
                                continue;
                            };
                            leaf = last_segment(member);
                        }
                        Some(Binding::Class(line)) => {
                            local = Some(line);
                            binding = None;
                        }
                        Some(_) => continue,
                        // A clean walk with no visible binding cannot borrow
                        // an import from a sibling or a later statement.
                        None if binding.is_some() && !scoped.is_empty() => continue,
                        None => binding = binding.filter(|b| b.python_top_level),
                    }
                }
                let pool = types.get(leaf).map_or(&[][..], Vec::as_slice);
                let candidates = pool.iter().copied().filter(|s| {
                    s.id != from.id
                        && compatible(&from.language, &s.language)
                        && local.is_none_or(|line| {
                            s.file_path == from.file_path && s.relation_start() == line
                        })
                });
                // A JavaScript or TypeScript class's `extends` value that
                // leads to a class through an import or a const alias. A
                // class it decides wins over the type-import choice below,
                // even a blocked one.
                let aliased = aliases.base(file, from, &spelling, extends == Some(true), binding);
                let choice = if from.language == "Scala" {
                    scala
                        .resolve(from, &spelling)
                        .map_or(type_imports::Choice::Blocked, type_imports::Choice::Bound)
                } else if let Some((module, member)) = &imported {
                    type_imports.python_type(
                        modules,
                        file,
                        from,
                        module,
                        member,
                        candidates.clone(),
                    )
                } else {
                    type_imports.choose(file, Some(from), &spelling, binding, candidates.clone())
                };
                // Keep an unresolved Scala base in its written position. It
                // can mask earlier methods, even with a workspace namesake.
                if from.language != "Scala"
                    && matches!(choice, type_imports::Choice::Blocked)
                    && candidates.clone().next().is_some()
                    && aliased.is_none()
                {
                    continue;
                }
                let visible = kotlin
                    .then(|| type_imports.kotlin_type(file, from, &spelling, candidates.clone()))
                    .flatten();
                let mut to = match aliased.map(Some).or(visible) {
                    Some(to) => to,
                    None => choice.or_else(|| {
                        candidates
                            .clone()
                            .find(|s| s.file_path == from.file_path)
                            .or_else(|| candidates.clone().next())
                    }),
                };
                let is_interface =
                    |t: &Symbol| matches!(t.kind.as_str(), "protocol" | "interface" | "trait");
                let interface = to.is_some_and(is_interface);
                let extends = match extends {
                    Some(extends) => Some(
                        extends
                            && !(matches!(from.language.as_str(), "Swift" | "Kotlin" | "Scala")
                                && !matches!(
                                    from.kind.as_str(),
                                    "interface" | "protocol" | "trait"
                                )
                                && interface),
                    ),
                    // Only a declaration chosen by visibility, or a name that
                    // every candidate declares the same way, decides the kind.
                    None if visible.is_some() => to.map(|_| !interface),
                    None => {
                        let mut sorts = candidates.clone().map(is_interface);
                        let first = sorts.next();
                        let agreed = first.filter(|&sort| sorts.all(|s| s == sort));
                        if agreed.is_none() {
                            to = None;
                        }
                        agreed.map(|interface| !interface)
                    }
                };
                if let Some(to) = to {
                    if from.language != "Rust" {
                        if extends == Some(true) {
                            index.parent.entry(&from.id).or_insert(&to.id);
                        }
                        index.children.entry(&to.id).or_default().push(&from.id);
                        index.supers.entry(&from.id).or_default().push(&to.id);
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
        index.scala = receivers::scala::Dispatch::new(
            inv,
            &index,
            &scala,
            index
                .bases
                .values()
                .flatten()
                .filter(|base| jvm(&base.from.language))
                .map(|base| (base.from.id.as_str(), base.to.map(|s| s.id.as_str()))),
        );
        index.objc = super::objc::Methods::new(inv, &index.parent);
        index
    }

    pub(in crate::edges) fn finish(&self, emit: &mut dyn FnMut(Relation)) {
        let mut emitted = HashSet::new();
        for &(child, parent) in &self.overrides {
            let Some(methods) = self.methods.get(child) else {
                continue;
            };
            let mut names: Vec<_> = methods.keys().copied().collect();
            names.sort_unstable();
            for name in names {
                let from = methods[name];
                for (to, direct) in self.overridden(parent, name) {
                    if from.id == to.id || !emitted.insert((&from.id, &to.id)) {
                        continue;
                    }
                    let (confidence, reason) = if direct {
                        (
                            0.85,
                            "method shares a name with a method on a resolved supertype",
                        )
                    } else {
                        (
                            0.8,
                            "method shares a name with a method on a resolved ancestor type",
                        )
                    };
                    let mut r = resolved_call(from, to, confidence, reason, "module", "exact");
                    r.kind = "OVERRIDES".into();
                    evidence(&mut r, from, "method_declaration", name);
                    emit(r)
                }
            }
        }
    }

    /// The nearest declaration of `name` on `parent` or, when `parent` does
    /// not declare it, on each of its supertypes in declaration order. The
    /// flag reports a declaration on `parent` itself.
    fn overridden(&self, parent: &'a str, name: &str) -> Vec<(&'a Symbol, bool)> {
        if let Some(to) = self.methods.get(parent).and_then(|m| m.get(name)) {
            return vec![(*to, true)];
        }
        let mut found = Vec::new();
        let mut seen = HashSet::from([parent]);
        let mut queue: std::collections::VecDeque<_> = self
            .supers
            .get(parent)
            .into_iter()
            .flatten()
            .map(|&s| (s, 1))
            .collect();
        while let Some((owner, depth)) = queue.pop_front() {
            if depth > 32 || !seen.insert(owner) {
                continue;
            }
            if let Some(to) = self.methods.get(owner).and_then(|m| m.get(name)) {
                if !found.iter().any(|(s, _): &(&Symbol, bool)| s.id == to.id) {
                    found.push((*to, false));
                }
                continue;
            }
            for &next in self.supers.get(owner).into_iter().flatten() {
                queue.push_back((next, depth + 1));
            }
        }
        found
    }
    pub(in crate::edges) fn inheritance(&self, calls: &Calls<'_>, emit: &mut dyn FnMut(Relation)) {
        for base in self
            .bases
            .get(calls.source.path.as_str())
            .into_iter()
            .flatten()
        {
            let from = base.from;
            let kinds: &[&str] = match base.extends {
                Some(true) => &["EXTENDS", "INHERITS"],
                Some(false) => &["IMPLEMENTS"],
                // An unresolved supertype keeps only the kind-neutral relation.
                None => &["INHERITS"],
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
                    reason: if base.extends.is_none() {
                        format!(
                            "{relation} unresolved supertype: no declaration decides EXTENDS or IMPLEMENTS"
                        )
                    } else {
                        format!(
                            "{relation} {}",
                            if scope == "file" {
                                "resolved to local type declaration"
                            } else {
                                "matched a type by name"
                            }
                        )
                    },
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
                if let Some(sites) = calls.sites {
                    sites.base(&r, from, &base.name);
                }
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
            "PHP" => {
                for anchor in file.symbols.iter().filter(|s| is_type(s)) {
                    let mut seen = HashSet::new();
                    for (spelling, target) in self.php_mixins(&anchor.id) {
                        if seen.insert(spelling) {
                            emit(mixin_relation(
                                anchor,
                                last_segment(spelling),
                                target.filter(|t| t.id != anchor.id),
                            ));
                        }
                    }
                }
                return;
            }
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
                for spelling in names.get(1).unwrap().as_str().split(',').map(str::trim) {
                    let name = last_segment(spelling);
                    if name.is_empty() || !seen.insert(name) {
                        continue;
                    }
                    let lookup =
                        last_segment(calls.type_imports.lookup_name(file, Some(anchor), spelling));
                    let candidates = calls
                        .global
                        .get(lookup)
                        .into_iter()
                        .flatten()
                        .copied()
                        .chain(self.other_named.get(lookup).into_iter().flatten().copied())
                        .filter(|t| {
                            t.language == anchor.language
                                && t.id != anchor.id
                                && t.name == lookup
                                && (is_type(t) || t.kind == "module")
                        });
                    let to = calls
                        .type_imports
                        .choose(file, Some(anchor), spelling, None, candidates.clone())
                        .or_else(|| candidates.min_by_key(|s| s.file_path != file.path));
                    emit(mixin_relation(anchor, name, to));
                }
            }
        }
    }
}

fn mixin_relation(anchor: &Symbol, name: &str, to: Option<&Symbol>) -> Relation {
    let local = to.is_some_and(|t| t.file_path == anchor.file_path);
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
    r
}
