use super::*;

impl Calls<'_> {
    /// Resolve a direct call in the same order used for call, async and flow
    /// sites. Return the target metadata before the caller adds its evidence.
    pub(in crate::edges) fn targets(
        &self,
        from: Option<&Symbol>,
        name: &str,
        allow_methods: bool,
    ) -> Vec<Relation> {
        self.targets_at(from, name, allow_methods, self.scoped_use(from, name))
    }

    pub(in crate::edges) fn targets_at(
        &self,
        from: Option<&Symbol>,
        name: &str,
        allow_methods: bool,
        sites: Option<&crate::syntax::js_scopes::ScopedUse>,
    ) -> Vec<Relation> {
        // Flow and asynchronous call sites reuse direct resolution without
        // going through the PHP call scanner.
        if let Some(from) = from.filter(|_| self.source.language == "PHP") {
            if let Some(spec) = self.type_imports.php_function_import(
                &self.source.path,
                from.source_start_byte,
                name,
            ) {
                return self
                    .modules
                    .php_function(spec)
                    .filter(|to| to.id != from.id)
                    .map(|to| {
                        resolved_call(
                            from,
                            to,
                            0.86,
                            "direct call expression resolved through import path",
                            "module",
                            "import_resolved",
                        )
                    })
                    .into_iter()
                    .collect();
            }
        }
        if let Some(scopes) = &self.py {
            let bindings = scopes.targets(from, name);
            if !bindings.is_empty() {
                return bindings
                    .iter()
                    .flat_map(|(member, module)| {
                        self.python_target(from, name, member, module, allow_methods)
                    })
                    .collect();
            }
            // An enclosing body can contain a call owned by a nested scope.
            // When no import is visible to this owner, use ordinary name
            // resolution unless the lexical scope explicitly shadows it.
            if scopes.malformed
                && self
                    .bindings
                    .get(name)
                    .is_some_and(|b| !b.python_aliases.is_empty())
            {
                return vec![];
            }
            if !scopes.generic_allowed(from, name) {
                return vec![];
            }
            if !scopes.malformed {
                return self.bound_targets(from, name, allow_methods, None, Some(name));
            }
        }
        let binding = self.bindings.get(name);
        let member = binding.and_then(|b| b.member.as_deref());
        let mut targets = vec![];
        if let Some(sites) = sites {
            for pos in &sites.locals {
                if let Some(binding) = self.destructured(name, *pos) {
                    targets.extend(self.bound_targets(
                        from,
                        binding.member.as_deref().unwrap_or(name),
                        allow_methods,
                        Some(binding),
                        None,
                    ));
                    continue;
                }
                if let Some(local) = self
                    .local_callable(name, *pos)
                    .filter(|s| from.is_none_or(|caller| caller.id != s.id))
                {
                    targets.push(Relation {
                        from_id: from.map_or_else(|| self.source.id.clone(), |s| s.id.clone()),
                        to_id: local.id.clone(),
                        kind: if is_type(local) {
                            "CONSTRUCTS"
                        } else {
                            "CALLS"
                        }
                        .into(),
                        confidence: 0.92,
                        reason: call_forms::local_reason(&self.source.language, local).into(),
                        relation_scope: "file".into(),
                        resolution: "exact".into(),
                        target_kind: "symbol".into(),
                        ..Default::default()
                    });
                }
            }
            if !sites.imported || self.stores.pinia(name) {
                return targets;
            }
        }
        let imported = self.bound_targets(
            from,
            member.unwrap_or(name),
            allow_methods,
            binding,
            sites.is_none().then_some(name),
        );
        if targets.is_empty() {
            return imported;
        }
        targets.extend(imported);
        targets
    }
    pub(super) fn python_target(
        &self,
        from: Option<&Symbol>,
        name: &str,
        member: &str,
        module: &str,
        allow_methods: bool,
    ) -> Vec<Relation> {
        if let Some((path, original)) =
            self.modules
                .python_origin(&self.source.path, module, member)
        {
            let binding = imports::Binding {
                resolved: HashSet::from([path]),
                ..Default::default()
            };
            return self.bound_targets(from, original, allow_methods, Some(&binding), None);
        }
        let custom;
        let bound = if let Some(b) = self.bindings.get(name).filter(|b| b.raw.len() == 1) {
            b
        } else {
            custom = imports::Binding::python(module, member);
            &custom
        };
        self.bound_targets(
            from,
            member,
            allow_methods,
            Some(bound),
            (member == name).then_some(name),
        )
    }
    pub(super) fn bound_targets(
        &self,
        from: Option<&Symbol>,
        name: &str,
        allow_methods: bool,
        binding: Option<&imports::Binding<'_>>,
        local_name: Option<&str>,
    ) -> Vec<Relation> {
        let lang = self.source.language.as_str();
        let id = from.map_or(&self.source.id, |s| &s.id);
        let methods = allow_methods
            || matches!(
                lang,
                "Java"
                    | "C#"
                    | "C++"
                    | "Dart"
                    | "Elixir"
                    | "Groovy"
                    | "Kotlin"
                    | "Scala"
                    | "Ruby"
                    | "Swift"
                    | "Rust"
            );
        let eligible = |s: &&Symbol| {
            s.kind != "macro"
                && self.direct_candidate(s)
                && (methods || s.kind != "method")
                && (lang != "PHP" || !is_type(s))
                && &s.id != id
                && (!s.local || from.is_some_and(|p| js_calls::reachable(p, s)))
        };
        let build =
            |to: &Symbol, confidence: f64, reason: &str, scope: &str, resolution: &str| Relation {
                from_id: id.clone(),
                to_id: to.id.clone(),
                kind: if is_type(to) { "CONSTRUCTS" } else { "CALLS" }.into(),
                confidence,
                reason: reason.into(),
                relation_scope: scope.into(),
                resolution: resolution.into(),
                target_kind: "symbol".into(),
                ..Default::default()
            };
        let mut imported = Vec::new();
        if self
            .constructor(from, name, binding, eligible)
            .emit_constructor(|to, confidence, reason, resolution| {
                imported.push(build(to, confidence, reason, "module", resolution))
            })
        {
            return imported;
        }
        let mut local = local_name
            .and_then(|local| self.file.get(local))
            .into_iter()
            .flatten()
            .copied()
            .filter(eligible);
        if let Some(mut best) = local.next() {
            let at = from.map_or(0, |s| s.start_line);
            let mut count = 1;
            for other in local {
                count += 1;
                if other.start_line.abs_diff(at) < best.start_line.abs_diff(at) {
                    best = other
                }
            }
            if count == 1 {
                let mut targets = vec![build(
                    best,
                    0.92,
                    call_forms::local_reason(lang, best),
                    "file",
                    "exact",
                )];
                if lang == "SQL" {
                    for to in sql::canonical(best, self.global) {
                        targets.push(build(
                            to,
                            0.54,
                            "SQL migration-script call also linked to canonical same-qualified routine",
                            "workspace",
                            "name_only",
                        ));
                    }
                }
                return targets;
            }
            return vec![build(best,0.62,&format!("ambiguous same-file call: nearest candidate among {count} same-name declarations"),"file","name_only")];
        }
        if binding.is_none() && self.stores.pinia(name) {
            // A shadowing parameter may have no declaration record. It still
            // prevents fallback to a same-named function in another file.
            return vec![];
        }
        let all = self.global.get(name).map_or(&[][..], Vec::as_slice);
        // Objective-C and Swift may use C definitions directly, including
        // from the file-level call scan, without a named import binding.
        let foreign = if matches!(lang, "Objective-C" | "Swift") {
            let start = self.foreign.partition_point(|s| s.name.as_str() < name);
            &self.foreign[start..]
        } else {
            &[][..]
        };
        let candidates = all
            .iter()
            .chain(foreign.iter().take_while(|s| s.name == name))
            .copied()
            .filter(eligible)
            .filter(|s| {
                if lang == "Objective-C" && s.language == "Swift" {
                    return swift_exposure::visible(s);
                }
                compatible(lang, &s.language)
                    || lang == "Objective-C" && s.language == "C++" && full_c::compatible(lang, s)
            });
        if let Some(bound) = binding {
            let mut selected: Vec<_> = candidates
                .clone()
                .filter(|s| bound.matches_call(&self.source.path, &s.file_path))
                .collect();
            if let Some(&first) = selected.first() {
                if selected.len() > 1
                    && !first.qualified_name.is_empty()
                    && !first.file_path.is_empty()
                    && selected.iter().all(|s| {
                        s.file_path == first.file_path
                            && s.language == first.language
                            && s.qualified_name == first.qualified_name
                            && s.kind == first.kind
                    })
                    && selected.iter().filter(|s| !s.bodyless).count() == 1
                {
                    selected.retain(|s| !s.bodyless);
                }
                if selected.len() == 1 {
                    return vec![build(
                        selected[0],
                        0.86,
                        "direct call expression resolved through import path",
                        "module",
                        "import_resolved",
                    )];
                }
                let reason = format!(
                    "ambiguous imported call: candidate among {} same-name declarations",
                    selected.len()
                );
                return selected
                    .into_iter()
                    .map(|to| build(to, 0.62, &reason, "module", "name_only"))
                    .collect();
            }
            if bound.member.is_some() {
                return vec![];
            }
            if js(lang) && !bound.missing_alias {
                let mut exported = candidates
                    .filter(|s| resolver::exported(s.signature.trim().as_bytes(), name.as_bytes()));
                if let (Some(s), None) = (exported.next(), exported.next()) {
                    return vec![build(
                        s,
                        0.64,
                        "JS/TS imported name matched unique exported workspace symbol",
                        "module",
                        "import_resolved",
                    )];
                }
            }
            if self.py.as_ref().is_some_and(|scopes| scopes.malformed) {
                // Incomplete scope information cannot prove a cross-language import.
                return vec![];
            }
            let start = self.foreign.partition_point(|s| s.name.as_str() < name);
            let mut raw = all
                .iter()
                .chain(self.foreign[start..].iter().take_while(|s| s.name == name))
                .copied()
                .filter(eligible)
                .filter(|s| bound.matches_call(&self.source.path, &s.file_path));
            if let (Some(to), None) = (raw.next(), raw.next()) {
                return vec![build(
                    to,
                    0.84,
                    "direct call expression resolved through imported module path",
                    "module",
                    "import_resolved",
                )];
            }
            // An explicit binding suppresses the workspace fallback, even
            // when only the external module is present.
            return vec![];
        }
        if matches!(lang, "Go" | "Dart") {
            let mut siblings = candidates.clone().filter(|s| {
                s.kind != "method" && directory(&s.file_path) == directory(&self.source.path)
            });
            if let (Some(to), None) = (siblings.next(), siblings.next()) {
                return vec![build(
                    to,
                    0.8,
                    if lang == "Go" {
                        "direct call expression resolved to same-package symbol"
                    } else {
                        "direct call expression resolved to same-directory symbol"
                    },
                    "module",
                    "package",
                )];
            }
        }
        // A Svelte module cannot see instance declarations. Same-file
        // candidates have already been considered in the active script's
        // lexical scope. Do not reintroduce hidden names via the workspace.
        let mut it = candidates.filter(|s| {
            (lang != "Svelte" || s.file_path != self.source.path) && self.unbound_visible(s)
        });
        let Some(first) = it.next() else {
            return vec![];
        };
        let Some(second) = it.next() else {
            return vec![build(
                first,
                0.68,
                "direct call expression matched globally unique symbol name",
                "workspace",
                "name_only",
            )];
        };
        if lang == "PHP" {
            let mut remaining = vec![first, second];
            remaining.extend(it);
            let reason = format!(
                "ambiguous bare call: candidate among {} same-name declarations",
                remaining.len()
            );
            remaining.sort_by_key(|s| std::cmp::Reverse(s.end_line.saturating_sub(s.start_line)));
            return remaining
                .into_iter()
                .take(4)
                .map(|s| build(s, 0.55, &reason, "workspace", "name_only"))
                .collect();
        }
        vec![]
    }

    /// Report whether a name with no binding in the caller's file can still
    /// see `s`. Python reaches another file only through an import, and a
    /// star import is the only one that leaves no binding. A JavaScript or
    /// TypeScript module or component never exposes its top-level names
    /// globally, but a classic script and a `declare global` block do. Builtins and undeclared names stay unresolved.
    fn unbound_visible(&self, s: &Symbol) -> bool {
        if s.file_path == self.source.path {
            return true;
        }
        match self.source.language.as_str() {
            "Python" => {
                let stars = self.python_stars.get_or_init(|| self.star_imported());
                stars.modules.contains(python_stem(&s.file_path))
                    || stars
                        .named
                        .contains(&(python_stem(&s.file_path).to_owned(), s.name.to_string()))
                    || stars.imports.iter().any(|(path, module)| {
                        self.modules
                            .python_origin(path, module, &s.name)
                            .is_some_and(|(to, original)| {
                                to == s.file_path.as_str() && original == s.name.as_str()
                            })
                    })
            }
            "JavaScript" | "TypeScript" => match s.language.as_str() {
                // A component's script is always module scoped.
                "Vue" | "Svelte" | "Astro" => false,
                "JavaScript" | "TypeScript" => self
                    .js_scripts
                    .borrow_mut()
                    .entry(s.file_path.to_string())
                    .or_insert_with(|| {
                        self.modules
                            .js_source(&s.file_path)
                            .map_or_else(JsScope::default, JsScope::new)
                    })
                    .visible(s.source_start_byte),
                _ => true,
            },
            _ => true,
        }
    }

    /// Modules whose names reach this Python file through `from m import *`,
    /// followed through star imports in the modules they name. A module is
    /// keyed by its path stem so that its `.pyi` stub is included. Each star
    /// import is also kept, so that a name it re-exports can be followed.
    fn star_imported(&self) -> PythonStars {
        let mut stars = PythonStars::default();
        let mut pending = vec![self.source.path.clone()];
        while let Some(path) = pending.pop() {
            let Some(file) = self.modules.file(&path) else {
                continue;
            };
            let content = String::from_utf8_lossy(&file.content);
            let walked = path != self.source.path;
            imports::python_from(&content, |module, items, _| {
                if items.trim() != "*" {
                    // A star import also exposes the names a walked module
                    // imports by name, such as from core import helper.
                    if !walked {
                        return;
                    }
                    let Some((i, ..)) = self.modules.resolve(&path, module) else {
                        return;
                    };
                    let target = python_stem(self.modules.path(i));
                    for item in items
                        .lines()
                        .flat_map(|line| line.split('#').next().unwrap().split(','))
                    {
                        let (name, local) = imports::names(item.trim_matches(['(', ')']));
                        if !name.is_empty() && name == local {
                            stars.named.insert((target.to_owned(), name.to_owned()));
                        }
                    }
                    return;
                }
                stars.imports.push((path.to_string(), module.to_owned()));
                if let Some((i, ..)) = self.modules.resolve(&path, module) {
                    let target = self.modules.path(i);
                    if stars.modules.insert(python_stem(target).to_owned()) {
                        pending.push(target.to_owned());
                    }
                }
            });
        }
        stars
    }
}

#[derive(Default)]
pub(in crate::edges) struct PythonStars {
    modules: HashSet<String>,
    imports: Vec<(String, String)>,
    // (module stem, name) imported by name into a star-imported module.
    named: HashSet<(String, String)>,
}

fn python_stem(path: &str) -> &str {
    path.strip_suffix(".pyi")
        .or_else(|| path.strip_suffix(".py"))
        .unwrap_or(path)
}

/// Where a JavaScript or TypeScript file declares global names: everywhere
/// in a classic script, and inside `declare global { ... }` in a module.
#[derive(Default)]
pub(in crate::edges) struct JsScope {
    script: bool,
    globals: Vec<std::ops::Range<usize>>,
}

impl JsScope {
    fn new(source: &str) -> Self {
        let code = js_code(source);
        let bytes = code.as_bytes();
        let mut globals = Vec::new();
        for m in re!(r"\bdeclare[ \t\r\n]+global[ \t\r\n]*\{").find_iter(&code) {
            let mut depth = 0usize;
            for (i, &b) in bytes.iter().enumerate().skip(m.end() - 1) {
                match b {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            globals.push(m.end()..i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        JsScope {
            script: !js_module(source),
            globals,
        }
    }

    fn visible(&self, at: usize) -> bool {
        self.script || self.globals.iter().any(|r| r.contains(&at))
    }
}

/// Report whether JavaScript or TypeScript source is an ES or CommonJS
/// module rather than a classic script sharing one global scope.
fn js_module(source: &str) -> bool {
    let code = js_code(source);
    // A member such as loader.require( or a.exports.b = is not CommonJS.
    if re!(r#"(?m)(?:^|[^.\w$])(?:require[ \t]*\(|module\.exports\b|exports\.[\w$]+[ \t]*=)"#)
        .is_match(&code)
    {
        return true;
    }
    // Only a statement outside every bracket makes an ES module. An
    // export() method, an export: key or a namespace member does not.
    let mut top = code.into_bytes();
    let mut depth = 0usize;
    for b in &mut top {
        let byte = *b;
        if depth > 0 && byte != b'\n' {
            *b = b' ';
        }
        match byte {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    re!(r#"(?m)^[ \t]*(?:import[ \t]*[\w{*'"]|export\b)"#).is_match(&String::from_utf8_lossy(&top))
}

/// Blank comments and the contents of string and template literals, so
/// that only code can mark a file as a module. Delimiters stay in place.
fn js_code(source: &str) -> String {
    let mut out = source.as_bytes().to_vec();
    let mut i = 0;
    while i < out.len() {
        let rest = &out[i..];
        let end = if rest.starts_with(b"//") {
            rest.iter()
                .position(|&b| b == b'\n')
                .map_or(out.len(), |n| i + n)
        } else if rest.starts_with(b"/*") {
            rest[2..]
                .windows(2)
                .position(|w| w == b"*/")
                .map_or(out.len(), |n| i + n + 4)
        } else if let Some(&quote @ (b'\'' | b'"' | b'`')) = rest.first() {
            let mut j = i + 1;
            while j < out.len() && out[j] != quote && (quote == b'`' || out[j] != b'\n') {
                j += if out[j] == b'\\' { 2 } else { 1 };
            }
            let close = j.min(out.len());
            for b in &mut out[i + 1..close] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            i = close + 1;
            continue;
        } else {
            i += 1;
            continue;
        };
        for b in &mut out[i..end] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
        i = end;
    }
    String::from_utf8_lossy(&out).into_owned()
}
