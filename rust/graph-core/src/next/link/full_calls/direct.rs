//! Workspace-wide candidate arbitration. Family modules own name visibility
//! and the projection of language-specific imports onto common candidates.
use super::*;

#[path = "../../lang/jvm/direct_lookup.rs"]
mod static_imports;
use static_imports::JavaImport;
#[path = "../../lang/javascript/direct_lookup.rs"]
mod globals;
#[path = "../../lang/php/direct_lookup.rs"]
mod includes;
#[path = "../../lang/python/direct_lookup.rs"]
mod reexports;
#[path = "../../lang/dotnet/direct_lookup.rs"]
mod using_static;
pub(in crate::edges) use reexports::{FromImports, PythonStars};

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
        let rules = bind::rules(&self.source.language);
        if rules.names == Names::Namespaced {
            if let Some(targets) = self.php_imported_call(from, name) {
                return targets;
            }
        }
        if let Some(targets) = self.python_lexical_call(from, name, allow_methods) {
            return targets;
        }
        let binding = self.bindings.get(name).or_else(|| {
            rules
                .java_receivers
                .then(|| self.bindings.get(imports::JAVA_STATIC_ON_DEMAND))
                .flatten()
        });
        let member = binding.and_then(|b| b.member.as_deref());
        let mut targets = vec![];
        if let Some(sites) = sites {
            self.script_local_calls(from, name, allow_methods, sites, &mut targets);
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
    pub(super) fn bound_targets(
        &self,
        from: Option<&Symbol>,
        name: &str,
        allow_methods: bool,
        binding: Option<&imports::Binding<'_>>,
        local_name: Option<&str>,
    ) -> Vec<Relation> {
        let lang = self.source.language.as_str();
        if binding.is_some_and(|b| self.private_import(b, name)) {
            return vec![];
        }
        // `import static X.*;` names members, never a type: a type keeps the
        // resolution it has without that import.
        let binding = binding.filter(|b| {
            !b.java_on_demand
                || !self
                    .global
                    .get(name)
                    .is_some_and(|all| all.iter().any(|s| is_type(s)))
        });
        let id = from.map_or(&self.source.id, |s| &s.id);
        let rules = bind::rules(lang);
        let methods = allow_methods || rules.methods;
        let visible = self.implicit_candidates(from, name, allow_methods);
        let eligible = |s: &&Symbol| {
            s.kind != "macro"
                && self.direct_candidate(s)
                && visible(s)
                && (methods || s.kind != "method")
                && (rules.names != Names::Namespaced || !is_type(s))
                && &s.id != id
                && (!s.local || from.is_some_and(|p| self.local_reachable(p, s)))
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
        // A Java static import is judged before same-file declarations: a
        // method of another class in the caller's file does not shadow it.
        if let Some(bound) = binding.filter(|_| rules.java_receivers) {
            let candidates = self
                .global
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(eligible)
                .filter(|s| compatible(lang, &s.language));
            return match self.java_static_import(from, name, bound, candidates) {
                JavaImport::Target(to) => vec![build(
                    to,
                    0.86,
                    "direct call expression resolved through import path",
                    "module",
                    "import_resolved",
                )],
                JavaImport::External => vec![],
                JavaImport::NameOnly => {
                    self.bound_targets(from, name, allow_methods, None, local_name)
                }
            };
        }
        let mut local = local_name
            .and_then(|local| self.file.get(local))
            .into_iter()
            .flatten()
            .copied()
            .filter(eligible);
        // Flow sites can spell qualified calls bare. Imports already name
        // their targets. Only filter the unbound direct-call candidates.
        let reaches = |s: &Symbol| {
            allow_methods || binding.is_some() || self.bare_reaches(from, name, s) != Some(false)
        };
        if let Some(first) = local.next() {
            let at = from.map_or(0, |s| s.start_line);
            let mut count = 0;
            // Count all namesakes for confidence, even when an unreachable
            // one is nearer than the caller's own or inherited declaration.
            let Some(best) = std::iter::once(first)
                .chain(local)
                .inspect(|_| count += 1)
                .filter(|s| reaches(s))
                .min_by_key(|s| s.start_line.abs_diff(at))
            else {
                // All the local methods were provably unrelated. A member
                // on a base or another partial declaration may now be the
                // unique reachable target. Do not change workspace ambiguity
                // when there was no local match to replace.
                let remote = self
                    .global
                    .get(name)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|s| s.language == "C#" && s.file_path != self.source.path)
                    .filter(eligible);
                let Some(to) = self.bare_replacement(from, name, remote) else {
                    return vec![];
                };
                return vec![build(
                    to,
                    if count == 1 { 0.68 } else { 0.62 },
                    "C# call matched one reachable method outside the caller's file",
                    "workspace",
                    "name_only",
                )];
            };
            if count == 1 {
                let mut targets = vec![build(
                    best,
                    0.92,
                    call_forms::local_reason(lang, best),
                    "file",
                    "exact",
                )];
                if rules.pass == FilePass::Sql {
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
            if let (Some(policy), Some(caller), None, Some(local)) =
                (rules.literal_overloads, from, binding, local_name)
            {
                let candidates = self
                    .file
                    .get(local)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(eligible)
                    .filter(|s| reaches(s));
                if let Some(selection) = overloads::select(
                    policy,
                    rules.forwarded,
                    self.source,
                    caller,
                    name,
                    candidates.clone(),
                )
                .or_else(|| {
                    using_static::csharp_fixed_overload(self.source, caller, name, candidates)
                }) {
                    return vec![build(
                        selection.target,
                        0.83,
                        selection.reason,
                        "file",
                        "type_inferred",
                    )];
                }
            }
            return vec![build(best,0.62,&format!("ambiguous same-file call: nearest candidate among {count} same-name declarations"),"file","name_only")];
        }
        if let Some((to, confidence, reason, scope, resolution)) = local_name
            .filter(|_| binding.is_none())
            .and_then(|name| self.alias_edge(from, name, None))
        {
            return vec![build(to, confidence, reason, scope, resolution)];
        }
        let all = self.global.get(name).map_or(&[][..], Vec::as_slice);
        if lang == "C#" {
            if let Some(members) =
                self.using_static(from, name, all.iter().copied().filter(eligible))
            {
                return members
                    .into_iter()
                    .map(|to| {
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
            if let Some((to, confidence, reason, scope, resolution)) =
                self.alias_edge(from, name, Some(bound))
            {
                return vec![build(to, confidence, reason, scope, resolution)];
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
                if !importable(lang, &to.language) {
                    return vec![];
                }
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
            if let Some(to) = self.included_target(from, name, candidates.clone()) {
                return vec![build(
                    to,
                    0.86,
                    "PHP function call resolved through included file",
                    "module",
                    "import_resolved",
                )];
            }
        }
        if lang == "Dart" && dart::predeclared(name) {
            return vec![];
        }
        if rules.sibling != bind::Sibling::None {
            let mut siblings = candidates.clone().filter(|s| {
                s.kind != "method" && directory(&s.file_path) == directory(&self.source.path)
            });
            if let (Some(to), None) = (siblings.next(), siblings.next()) {
                return vec![build(
                    to,
                    0.8,
                    if rules.sibling == bind::Sibling::Package {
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
            (lang != "Svelte" || s.file_path != self.source.path) && self.unbound_visible(from, s)
        });
        let Some(first) = it.next() else {
            return vec![];
        };
        let Some(second) = it.next() else {
            if !reaches(first) {
                return vec![];
            }
            // Another file's name reaches this one through scope: a Python
            // import or a JavaScript or TypeScript global declaration.
            let (reason, scope) = match lang {
                _ if first.file_path == self.source.path => (
                    "direct call expression matched globally unique symbol name",
                    "workspace",
                ),
                "Python" => (
                    "direct call expression resolved through a star or named import",
                    "module",
                ),
                "JavaScript" | "TypeScript"
                    if matches!(first.language.as_str(), "JavaScript" | "TypeScript" | "Vue") =>
                {
                    (
                        "direct call expression resolved to a global script declaration",
                        "workspace",
                    )
                }
                _ => (
                    "direct call expression matched globally unique symbol name",
                    "workspace",
                ),
            };
            return vec![build(first, 0.68, reason, scope, "name_only")];
        };
        if rules.names == Names::Namespaced {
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
    fn unbound_visible(&self, from: Option<&Symbol>, s: &Symbol) -> bool {
        if s.file_path == self.source.path {
            return true;
        }
        match self.source.language.as_str() {
            "Rust" => self.rust_unbound_visible(from, s),
            "Python" => self.star_visible(s),
            "JavaScript" | "TypeScript" => self.script_global(from, s),
            // A workspace match alone cannot displace an implicit import
            // or a runtime function. Explicit bindings have already won.
            // Keep this compatibility change to newly admitted calls.
            // The package and import rules apply equally to functions
            // and constructors, including implicit runtime types.
            "Kotlin"
                if s.kind == "method"
                    && crate::next::use_family("Kotlin")
                    && crate::edges::resolver::formerly_filtered(&s.name) =>
            {
                true
            }
            "Kotlin"
                if crate::next::use_family("Kotlin")
                    && crate::edges::resolver::formerly_filtered(&s.name) =>
            {
                let package = self.type_imports.namespace(&s.file_path, 0);
                self.type_imports
                    .kotlin_visibility(&self.source.path, package, &s.name)
                    .is_some()
            }
            "Lua" if crate::next::use_family("Lua") && s.name == "print" => false,
            _ => true,
        }
    }
}
