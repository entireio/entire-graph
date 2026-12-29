use super::*;

impl Calls<'_> {
    pub(in crate::edges::full_calls) fn python_target(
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
    pub(super) fn star_visible(&self, s: &Symbol) -> bool {
        let stars = self.python_stars.get_or_init(|| self.star_imported());
        stars
            .modules
            .get(python_stem(&s.file_path))
            .is_some_and(|filters| filters.iter().any(|f| f.allows(&s.name)))
            || stars
                .named
                .contains(&(python_stem(&s.file_path).to_owned(), s.name.to_string()))
    }
    /// Modules whose names reach this Python file through `from m import *`,
    /// followed through star imports in the modules they name, and the
    /// names those modules re-export by name through any number of hops.
    /// A module is keyed by its path stem so that its `.pyi` stub is
    /// included.
    fn star_imported(&self) -> PythonStars {
        let mut stars = PythonStars::default();
        // A path walked through stars with the export filter of the modules
        // above it, or for one name it re-exports (Some((name in this module,
        // name the caller sees))). Aliases are followed; a target counts only
        // when the name finally defined is the one the caller sees. A star
        // import binds only a module's literal __all__, or else its names
        // without a leading underscore. The seen sets stop cycles: filters
        // only narrow, so each module is walked a bounded number of times.
        let mut pending: Vec<(String, Walk)> =
            vec![(self.source.path.clone(), Walk::Star(Exports::default()))];
        let mut seen_names = HashSet::new();
        let mut seen_stars = HashSet::new();
        while let Some((path, walk)) = pending.pop() {
            let Some(file) = self.modules.file(&path) else {
                continue;
            };
            let walked = path != self.source.path;
            let Some(imports) = self.from_imports(&path, file) else {
                continue;
            };
            // What this module exports through a star, combined with the
            // modules above it. The caller's own file filters nothing.
            let here = match &walk {
                Walk::Star(above) if walked => {
                    let here = above.and(&imports.all);
                    let filters = stars
                        .modules
                        .entry(python_stem(&path).to_owned())
                        .or_default();
                    if !filters.contains(&here) {
                        filters.push(here.clone());
                    }
                    Some(here)
                }
                Walk::Star(above) => Some(above.clone()),
                Walk::Name(..) => None,
            };
            for (module, names, _) in imports.imports.iter().cloned() {
                let target = self
                    .modules
                    .resolve(&path, &module)
                    .map(|(i, ..)| self.modules.path(i));
                let Some(target) = target else {
                    continue;
                };
                let stem = python_stem(target).to_owned();
                let mut follow = |name: String, top: String, stars: &mut PythonStars| {
                    if name == top {
                        stars.named.insert((stem.clone(), name.clone()));
                    }
                    if seen_names.insert((stem.clone(), name.clone(), top.clone())) {
                        pending.push((target.to_owned(), Walk::Name(name, top)));
                    }
                };
                let Some(names) = names else {
                    match (&walk, &here) {
                        // The followed name may come through a further star,
                        // which binds it only if that module exports it.
                        (Walk::Name(name, top), _) => {
                            let exported = self
                                .modules
                                .file(target)
                                .and_then(|f| self.from_imports(target, f))
                                .is_none_or(|m| Exports::default().and(&m.all).allows(name));
                            if exported {
                                follow(name.clone(), top.clone(), &mut stars);
                            }
                        }
                        (Walk::Star(_), Some(here)) => {
                            if seen_stars.insert((stem.clone(), here.clone())) {
                                pending.push((target.to_owned(), Walk::Star(here.clone())));
                            }
                        }
                        _ => {}
                    }
                    continue;
                };
                // A star import also exposes the names a walked module
                // imports by name, such as from core import helper or
                // from core import helper as public, through any number of
                // further named re-exports. The caller's own named imports
                // count too: one the import binding missed, such as an
                // import in try that except rebinds, still names its module.
                for (original, local) in names {
                    let top = match (&walk, &here) {
                        (Walk::Name(name, top), _) if *name == local => top.clone(),
                        (Walk::Name(..), _) => continue,
                        (Walk::Star(_), Some(here)) if here.allows(&local) => local,
                        _ => continue,
                    };
                    follow(original, top, &mut stars);
                }
            }
        }
        stars
    }
}

/// How the star walk reached a module.
enum Walk {
    Star(Exports),
    Name(String, String),
}

/// The names a chain of star imports lets through: those in every literal
/// __all__ along it, and, if any module in it has no __all__, only names
/// without a leading underscore.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub(in crate::edges) struct Exports {
    all: Option<std::collections::BTreeSet<String>>,
    public: bool,
}

impl Exports {
    fn and(&self, all: &Option<Vec<String>>) -> Self {
        match all {
            Some(names) => {
                let names: std::collections::BTreeSet<String> = names.iter().cloned().collect();
                Exports {
                    all: Some(match &self.all {
                        Some(above) => above.intersection(&names).cloned().collect(),
                        None => names,
                    }),
                    public: self.public,
                }
            }
            None => Exports {
                all: self.all.clone(),
                public: true,
            },
        }
    }

    fn allows(&self, name: &str) -> bool {
        self.all.as_ref().is_none_or(|all| all.contains(name))
            && !(self.public && name.starts_with('_'))
    }
}

pub(in crate::edges) type FromImports = std::sync::Arc<crate::syntax::python_scopes::ModuleImports>;

impl Calls<'_> {
    /// A Python file's from-imports, parsed once per snapshot under the
    /// relation-phase scope budget. A parse failure is reported once and
    /// leaves the file without visible imports.
    fn from_imports(&self, path: &str, file: &File) -> Option<FromImports> {
        if let Some(crate::next::Projection::Python { imports, .. }) = file.projection() {
            return Some(imports.clone());
        }
        if let Some(cached) = self.python_imports.borrow().get(path) {
            return cached.clone();
        }
        let content = String::from_utf8_lossy(&file.content);
        let parsed = crate::syntax::python_scopes::from_imports(
            &content,
            self.scope_timeout.map(|(micros, _)| *micros),
        )
        .map(std::sync::Arc::new);
        if parsed.is_none() {
            let duration = self.scope_timeout.map_or("5s", |(_, label)| label.as_str());
            let mut d = crate::syntax::diagnostic(
                path,
                "E_PARSE_TIMEOUT",
                format!("context deadline exceeded: tree-sitter scope parse exceeded {duration}"),
            );
            d.effect_on_semantic_completeness = "relation-phase scope parse failed; star imports of this file are not followed, so calls through them get no by-name edge".into();
            self.scope_failures
                .borrow_mut()
                .entry(path.to_owned())
                .or_insert(d);
        }
        self.python_imports
            .borrow_mut()
            .insert(path.to_owned(), parsed.clone());
        parsed
    }
}

#[derive(Default)]
pub(in crate::edges) struct PythonStars {
    // Star-walked module stems with the export filters that reach them.
    modules: HashMap<String, Vec<Exports>>,
    // (module stem, name) imported by name into a star-imported module.
    named: HashSet<(String, String)>,
}

fn python_stem(path: &str) -> &str {
    path.strip_suffix(".pyi")
        .or_else(|| path.strip_suffix(".py"))
        .unwrap_or(path)
}

impl Calls<'_> {
    pub(super) fn python_lexical_call(
        &self,
        from: Option<&Symbol>,
        name: &str,
        allow_methods: bool,
    ) -> Option<Vec<Relation>> {
        let scopes = self.py.as_ref()?;
        let bindings = scopes.targets(from, name);
        if !bindings.is_empty() {
            return Some(
                bindings
                    .iter()
                    .flat_map(|(member, module)| {
                        self.python_target(from, name, member, module, allow_methods)
                    })
                    .collect(),
            );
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
            return Some(vec![]);
        }
        if !scopes.generic_allowed(from, name) {
            return Some(vec![]);
        }
        if !scopes.malformed {
            return Some(self.bound_targets(from, name, allow_methods, None, Some(name)));
        }
        None
    }
}
