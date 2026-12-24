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
    // The workspace supertypes of a Java class declared in one of `files`,
    // by qualified name, each marked when it is an interface. A supertype
    // resolves as Java resolves it from the file that names it; a branch
    // ends at the first supertype the workspace does not declare. Only
    // `extends` is followed unless `interfaces` asks for `implements` too.
    fn java_supers(
        &self,
        class: &str,
        files: &HashSet<&str>,
        interfaces: bool,
    ) -> HashMap<String, bool> {
        let class_decl = |s: &&Symbol| {
            s.language == "Java"
                && matches!(s.kind.as_str(), "class" | "interface" | "enum" | "record")
        };
        let package = |path: &str| self.type_imports.namespace(path, 0).to_owned();
        let qualified = |package: String, name: &str| {
            if package.is_empty() {
                name.to_owned()
            } else {
                format!("{package}.{name}")
            }
        };
        let mut supers = HashMap::new();
        let mut queue: Vec<&Symbol> = self
            .global
            .get(class)
            .into_iter()
            .flatten()
            .find(|s| class_decl(s) && files.contains(s.file_path.as_str()))
            .map(|s| *s)
            .into_iter()
            .collect();
        let mut visited = 0;
        while let Some(s) = queue.pop() {
            visited += 1;
            if visited > 64 {
                break;
            }
            // `class Box<T extends Number> extends Base`: skip the bound.
            let signature = hierarchy::strip_generics(&s.signature);
            let mut spellings = vec![];
            if let Some(c) =
                re!(r"\bextends\s+([\w.\s,]+?)\s*(?:\bimplements\b|\{|$)").captures(&signature)
            {
                spellings.extend(c[1].split(',').map(|t| t.trim().to_owned()));
            }
            if interfaces {
                if let Some(c) = re!(r"\bimplements\s+([\w.\s,]+?)\s*(?:\{|$)").captures(&signature)
                {
                    spellings.extend(c[1].split(',').map(|t| t.trim().to_owned()));
                }
            }
            for spelling in spellings.iter().filter(|t| !t.is_empty()) {
                // Java's order: a qualified name, a single-type import, the
                // file's own package, then on-demand (`import base.*;`) imports.
                let mut options = vec![];
                if spelling.contains('.') {
                    options.push(spelling.clone());
                } else if let Some(spec) = self
                    .type_imports
                    .specs(&s.file_path)
                    .find(|spec| spec.rsplit('.').next() == Some(spelling.as_str()))
                {
                    options.push(spec.clone());
                } else {
                    options.push(qualified(package(&s.file_path), spelling));
                    options.extend(
                        self.type_imports
                            .specs(&s.file_path)
                            .filter_map(|spec| spec.strip_suffix(".*"))
                            .map(|package| format!("{package}.{spelling}")),
                    );
                }
                let found = options.into_iter().find_map(|name| {
                    let simple = name.rsplit('.').next().unwrap_or_default();
                    let next = self.global.get(simple).into_iter().flatten().find(|d| {
                        class_decl(d) && qualified(package(&d.file_path), &d.qualified_name) == name
                    })?;
                    Some((name, *next))
                });
                if let Some((name, next)) = found {
                    if supers.insert(name, next.kind == "interface").is_none() {
                        queue.push(next);
                    }
                }
            }
        }
        supers
    }
    // Whether a Java member of one of the supertypes is inherited: a private
    // member is not, nor is an interface's static method. Its abstract and
    // default methods are, even into an abstract class.
    fn java_member_of(&self, member: &Symbol, supers: &HashMap<String, bool>) -> bool {
        let head = member.signature.split('(').next().unwrap_or_default();
        if re!(r"\bprivate\b").is_match(head) {
            return false;
        }
        let Some((owner, _)) = member.qualified_name.rsplit_once('.') else {
            return false;
        };
        let package = self.type_imports.namespace(&member.file_path, 0);
        let owner = if package.is_empty() {
            owner.to_owned()
        } else {
            format!("{package}.{owner}")
        };
        supers
            .get(&owner)
            .is_some_and(|&interface| !interface || !re!(r"\bstatic\b").is_match(head))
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
            // A method the enclosing Java class inherits shadows a static
            // import of the same name, even when overloads leave it open.
            if lang == "Java" {
                let owner = from
                    .and_then(|f| f.qualified_name.rsplit_once('.'))
                    .map(|(owner, _)| owner.rsplit('.').next().unwrap_or(owner));
                if let Some(owner) = owner {
                    let files = HashSet::from([self.source.path.as_str()]);
                    let supers = self.java_supers(owner, &files, true);
                    let inherited: Vec<_> = candidates
                        .clone()
                        .filter(|s| self.java_member_of(s, &supers))
                        .collect();
                    match inherited[..] {
                        [] => {}
                        [to] => {
                            return vec![build(
                                to,
                                0.68,
                                "Java call resolved to a method the enclosing class inherits",
                                "module",
                                "name_only",
                            )]
                        }
                        _ => return vec![],
                    }
                }
            }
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
                    .clone()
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
            // A Java static import of a workspace class may name a member
            // that class inherits: link it only through its superclasses.
            if lang == "Java" && !bound.resolved.is_empty() {
                let class = bound.raw.first().and_then(|raw| raw.rsplit('.').next());
                let supers = self.java_supers(class.unwrap_or_default(), &bound.resolved, false);
                let mut inherited = candidates
                    .clone()
                    .filter(|s| self.java_member_of(s, &supers));
                if let (Some(to), None) = (inherited.next(), inherited.next()) {
                    return vec![build(
                        to,
                        0.68,
                        "Java static import resolved to a member its class inherits",
                        "module",
                        "name_only",
                    )];
                }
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
