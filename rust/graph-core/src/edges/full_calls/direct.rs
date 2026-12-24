use super::*;

// Whether the caller declares `name` as a parameter, local or lambda
// parameter. A local binding hides any member, imported or not.
pub(in crate::edges) fn csharp_local_declares(file: &File, from: &Symbol, name: &str) -> bool {
    let Some(text) = file
        .content
        .get(from.source_start_byte..from.source_end_byte)
        .map(String::from_utf8_lossy)
    else {
        return false;
    };
    let code = resolver::masked(&text);
    let word = |c: char| c.is_alphanumeric() || c == '_';
    // `Type name` followed by `=`, `;`, `,`, `)` or `in`, or a lambda
    // parameter `name =>` / `(a, name) =>`.
    code.match_indices(name).any(|(at, _)| {
        let before = &code[..at];
        let after = &code[at + name.len()..];
        if before.ends_with(word) || after.starts_with(word) {
            return false;
        }
        let rest = after.trim_start();
        let typed = before.len() > before.trim_end().len()
            && before
                .trim_end()
                .ends_with(|c: char| word(c) || matches!(c, '>' | ']' | '?'));
        let declared = rest.starts_with(['=', ';', ',', ')']) && !rest.starts_with("==")
            || rest.starts_with("in") && !rest[2..].starts_with(word);
        let lambda = rest.starts_with("=>")
            || rest
                .strip_prefix(')')
                .is_some_and(|r| r.trim_start().starts_with("=>"));
        let open = before.is_empty()
            || before.ends_with(char::is_whitespace)
            || before.ends_with(['(', ',']);
        typed && declared || lambda && (open || typed)
    })
}

// Whether the caller spells a call to `name` bare (`name(`) and/or rooted
// (`\name(`). A namespace-qualified spelling (`A\name(`) counts as neither.
fn php_call_spellings(file: &File, from: Option<&Symbol>, name: &str) -> (bool, bool) {
    let range = from.map_or(0..file.content.len(), |s| {
        s.source_start_byte..s.source_end_byte
    });
    let Some(text) = file.content.get(range).map(String::from_utf8_lossy) else {
        return (false, false);
    };
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut bare, mut rooted) = (false, false);
    for (at, _) in text.match_indices(name) {
        let after = &text[at + name.len()..];
        if after.starts_with(word) || !after.trim_start().starts_with('(') {
            continue;
        }
        let before = &text[..at];
        match before.chars().next_back() {
            Some(c) if word(c) || matches!(c, '$' | '>' | ':') => {}
            Some('\\') => {
                let qualifier = before[..before.len() - 1].chars().next_back();
                if qualifier.is_some_and(word) {
                    continue;
                }
                rooted = true;
            }
            _ => {
                // `function name(` declares, it does not call.
                if !before.trim_end().ends_with("function") {
                    bare = true;
                }
            }
        }
    }
    (bare, rooted)
}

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
    // Whether the caller's type, a partial part of it, or one of its base
    // types declares `name` (any member, or one of `all`), following base
    // lists by name.
    fn csharp_hierarchy_declares(&self, from: &Symbol, name: &str, all: &[&Symbol]) -> bool {
        let Some(owner) = self
            .source
            .symbols
            .iter()
            .find(|s| s.id == from.container_id)
        else {
            return false;
        };
        let types = |name: &str| {
            self.global
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| is_type(s) && s.language == "C#")
        };
        let mut queue = vec![owner];
        let mut seen = HashSet::new();
        while let Some(ty) = queue.pop() {
            if seen.len() > 32 || !seen.insert(ty.id.as_str()) {
                continue;
            }
            let path = self.type_imports.type_path(&ty.id);
            for part in types(&ty.name).filter(|s| {
                s.id == ty.id || path.is_some() && self.type_imports.type_path(&s.id) == path
            }) {
                // Fields and properties (a delegate field, say) are members too,
                // though the call index does not hold them.
                let field = self.modules.file(&part.file_path).is_some_and(|f| {
                    f.symbols
                        .iter()
                        .any(|m| m.container_id == part.id && m.name == name)
                });
                if field
                    || all
                        .iter()
                        .any(|m| m.language == "C#" && m.container_id == part.id)
                {
                    return true;
                }
                let bases = part.signature.split_once(':').map_or("", |(_, rest)| rest);
                let bases = bases.split(" where ").next().unwrap_or_default();
                let bases = re!(r"<[^<>]*>").replace_all(bases, "");
                for base in bases.split(',') {
                    let base = base.trim().rsplit('.').next().unwrap_or_default();
                    if !base.is_empty() {
                        queue.extend(types(base));
                    }
                }
            }
        }
        false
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
        let all = self.global.get(name).map_or(&[][..], Vec::as_slice);
        if lang == "C#" {
            // `using static T;` makes T's static members callable unqualified.
            // Every match must belong to one imported type; overloads share it.
            let at = from.map_or(0, |s| s.source_start_byte);
            let types: Vec<_> = self
                .type_imports
                .csharp_static_types(&self.source.path, at)
                .collect();
            // C# member lookup finds the caller's own and inherited members
            // first. Walk the hierarchy only when a static import exists.
            if !types.is_empty()
                && !from.is_some_and(|f| {
                    csharp_local_declares(self.source, f, name)
                        || self.csharp_hierarchy_declares(f, name, all)
                })
            {
                let members: Vec<_> = all
                    .iter()
                    .copied()
                    .filter(eligible)
                    .filter(|s| {
                        s.language == "C#" && s.signature.split_whitespace().any(|w| w == "static")
                    })
                    .filter_map(|s| Some((self.type_imports.type_path(&s.container_id)?, s)))
                    .filter(|(owner, _)| types.contains(owner))
                    .collect();
                if members
                    .first()
                    .is_some_and(|(first, _)| members.iter().all(|(owner, _)| owner == first))
                {
                    return members
                        .into_iter()
                        .map(|(_, to)| {
                            build(
                                to,
                                0.86,
                                "C# call resolved through using static type",
                                "module",
                                "import_resolved",
                            )
                        })
                        .collect();
                }
            }
        }
        if binding.is_none() && self.stores.pinia(name) {
            // A shadowing parameter may have no declaration record. It still
            // prevents fallback to a same-named function in another file.
            return vec![];
        }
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
        if !self.php_included.is_empty() {
            // Including a file does not import its namespace. A bare call
            // in namespace N names N\f, else the global f.
            let caller = self
                .type_imports
                .namespace(&self.source.path, from.map_or(0, |s| s.source_start_byte));
            let namespace = |s: &Symbol| {
                self.type_imports
                    .namespace(&s.file_path, s.source_start_byte)
            };
            let included: Vec<_> = candidates
                .clone()
                .filter(|s| {
                    s.kind == "function"
                        && self
                            .php_included
                            .iter()
                            .any(|&i| self.modules.path(i) == s.file_path)
                })
                .filter(|s| namespace(s).eq_ignore_ascii_case(caller) || namespace(s).is_empty())
                .collect();
            let local: Vec<_> = included
                .iter()
                .copied()
                .filter(|s| !caller.is_empty() && namespace(s).eq_ignore_ascii_case(caller))
                .collect();
            // With both N\f and a global f included, the call site decides:
            // `f()` names N\f, `\f()` the global f. Read the caller's own
            // spellings; when both appear, do not guess.
            let global: Vec<_> = included
                .iter()
                .copied()
                .filter(|s| namespace(s).is_empty())
                .collect();
            let (bare, rooted) = php_call_spellings(self.source, from, name);
            let mut included = if local.is_empty() {
                if bare || rooted {
                    included
                } else {
                    vec![]
                }
            } else if global.is_empty() {
                if rooted {
                    vec![]
                } else {
                    local
                }
            } else {
                match (bare, rooted) {
                    (true, false) => local,
                    (false, true) => global,
                    _ => vec![],
                }
            }
            .into_iter();
            if let (Some(to), None) = (included.next(), included.next()) {
                return vec![build(
                    to,
                    0.86,
                    "PHP function call resolved through included file",
                    "module",
                    "import_resolved",
                )];
            }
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
        let mut it = candidates.filter(|s| lang != "Svelte" || s.file_path != self.source.path);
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
}
