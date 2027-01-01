//! Python package roots, stub shadowing and import forwarding.
use super::*;
enum PythonBinding {
    Defined,
    OpaqueImport,
    Forward(usize, String),
    External(String, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PythonOrigin<'a> {
    Local(usize, &'a str),
    External(&'a str, &'a str),
}

pub(super) struct PythonExports {
    names: HashMap<String, (usize, PythonBinding)>,
    stars: Vec<(usize, usize)>,
    all: Option<Vec<String>>,
}

impl<'a> Modules<'a> {
    // Keep stub-only declarations, but do not let a duplicate stub
    // displace an implementation in the workspace call and type indexes.
    // Build one temporary set per paired stub, not a scan per declaration.
    pub(in crate::edges) fn workspace_symbols(
        &self,
        file: &'a File,
    ) -> impl Iterator<Item = &'a Symbol> {
        let implemented = file
            .path
            .strip_suffix(".pyi")
            .and_then(|stem| self.file(&format!("{stem}.py")))
            .map(|source| {
                source
                    .symbols
                    .iter()
                    .filter(|s| !s.local)
                    .map(|s| (&s.qualified_name, &s.kind))
                    .collect::<HashSet<_>>()
            });
        file.symbols.iter().filter(move |s| {
            !implemented
                .as_ref()
                .is_some_and(|known| known.contains(&(&s.qualified_name, &s.kind)))
        })
    }

    pub(in crate::edges) fn python_module_exists(&self, spec: &str) -> bool {
        self.python_suffixes
            .contains(spec.replace('.', "/").as_str())
    }

    pub(in crate::edges) fn in_python_package(&self, path: &str) -> bool {
        let dir = directory(path);
        ["__init__.py", "__init__.pyi"]
            .iter()
            .any(|name| self.local.file(&clean(dir, name)).is_some())
    }

    fn scan_python_module(
        &self,
        i: usize,
        sites: bool,
        initializer: bool,
    ) -> (PythonExports, crate::syntax::python_scopes::Scopes) {
        let file = &self.inv.files[i];
        let mut exports = HashMap::new();
        let content = String::from_utf8_lossy(&file.content);
        let mut scopes = crate::syntax::python_scopes::Scopes::with_module_bindings(
            file,
            &content,
            sites,
            initializer,
            |public, at, binding| {
                use crate::syntax::python_scopes::Binding;
                let target = match binding {
                    Binding::Module(_) => PythonBinding::OpaqueImport,
                    // "from . import util" exposes the submodule itself.
                    Binding::Import((member, ".")) if public == member => return,
                    Binding::Import((member, module)) => match self.resolve(&file.path, module) {
                        Some((to, ..)) => PythonBinding::Forward(to, member.to_owned()),
                        // A local suffix with multiple possible roots is
                        // unresolved, but it is not a third-party export.
                        None if !module.starts_with('.') && !self.python_module_exists(module) => {
                            PythonBinding::External(module.to_owned(), member.to_owned())
                        }
                        None => PythonBinding::OpaqueImport,
                    },
                    _ => PythonBinding::Defined,
                };
                exports.insert(public.to_owned(), (at, target));
            },
        );
        let stars = scopes
            .stars
            .drain(..)
            .filter_map(|(at, spec)| self.resolve(&file.path, &spec).map(|r| (at, r.0)))
            .collect();
        (
            PythonExports {
                names: exports,
                stars,
                all: scopes.all.take(),
            },
            scopes,
        )
    }

    // Call resolution consumes each scope when it reaches the file. Other
    // indexes (notably signatures) only need exports for queried modules.
    pub(in crate::edges) fn python_initializers(
        &self,
        sites: bool,
    ) -> HashMap<usize, crate::syntax::python_scopes::Scopes> {
        let mut initializers = HashMap::new();
        for (&i, slot) in &self.python_exports {
            // Ordinary modules are queried lazily. Do not hold the call
            // scopes of every Python file in memory at the same time.
            if !stem(self.path(i)).ends_with("/__init__") {
                continue;
            }
            slot.get_or_init(|| {
                let (exports, scopes) = self.scan_python_module(i, sites, true);
                initializers.insert(i, scopes);
                exports
            });
        }
        initializers
    }

    fn python_bindings(&self, i: usize) -> Option<&PythonExports> {
        Some(
            self.python_exports
                .get(&i)?
                .get_or_init(|| self.scan_python_module(i, false, false).0),
        )
    }

    pub(in crate::edges) fn python_attribute(&self, i: usize, name: &str) -> bool {
        // Only a package initializer can shadow an importable child module.
        stem(self.path(i)).ends_with("/__init__")
            && self
                .python_bindings(i)
                .is_some_and(|exports| exports.names.contains_key(name))
    }

    // Follow explicit imports and package re-exports, then require the
    // module's final binding to be the function declaration itself.
    pub(in crate::edges) fn python_function(
        &self,
        path: &str,
        module: &str,
        member: &str,
    ) -> Option<&'a Symbol> {
        let (start, ..) = self.resolve(path, module)?;
        let PythonOrigin::Local(target, name) = self.python_export(start, member)? else {
            return None;
        };
        let (at, _) = self.python_bindings(target)?.names.get(name)?;
        self.inv.files[target].symbols.iter().find(|s| {
            s.kind == "function"
                && s.name == name
                && !s.local
                && s.container_id.is_empty()
                && (s.source_start_byte..s.source_end_byte).contains(at)
        })
    }

    pub(in crate::edges) fn python_origin(
        &self,
        path: &str,
        module: &str,
        name: &str,
    ) -> Option<(&'a str, &str)> {
        let (start, ..) = self.resolve(path, module)?;
        match self.python_export(start, name)? {
            PythonOrigin::Local(target, member) if target != start || member != name => {
                Some((self.path(target), member))
            }
            _ => None,
        }
    }

    // An absent name in a local module is not an external call. An explicit
    // import of a third-party name, however, carries its upstream spelling.
    pub(in crate::edges) fn python_external<'s>(
        &'s self,
        path: &str,
        module: &'s str,
        name: &'s str,
    ) -> Option<(&'s str, &'s str)> {
        let Some((start, ..)) = self.resolve(path, module) else {
            return Some((module, name));
        };
        match self.python_export(start, name)? {
            PythonOrigin::External(module, member) => Some((module, member)),
            _ => None,
        }
    }

    // A wildcard can expose a renamed constant from any module along
    // the chain. Collect candidate spellings once per file. python_export
    // still checks visibility, ambiguity and binding order at each use.
    pub(in crate::edges) fn python_constant_aliases(&self, path: &str) -> HashSet<String> {
        let mut aliases = HashSet::new();
        let mut seen = HashSet::new();
        let mut pending = Vec::from_iter(self.local.file(path));
        while let Some(i) = pending.pop() {
            if !seen.insert(i) {
                continue;
            }
            let Some(exports) = self.python_bindings(i) else {
                continue;
            };
            for (name, (_, binding)) in &exports.names {
                if matches!(binding, PythonBinding::Forward(..)) {
                    aliases.insert(name.clone());
                }
            }
            pending.extend(exports.stars.iter().map(|&(_, target)| target));
        }
        aliases
    }

    // The import scanner identifies the module, but a later assignment
    // or declaration may have replaced the receiver in the module frame.
    pub(in crate::edges) fn python_receiver_rebound(&self, path: &str, name: &str) -> bool {
        self.local
            .file(path)
            .and_then(|i| self.python_bindings(i))
            .and_then(|exports| exports.names.get(name))
            .is_some_and(|(_, binding)| matches!(binding, PythonBinding::Defined))
    }

    // A read in a function sees the final module binding, even when an
    // import and an assignment in that module have the same spelling.
    pub(in crate::edges) fn python_value(&self, path: &str, name: &str) -> Option<(&'a str, &str)> {
        match self.python_export(self.local.file(path)?, name)? {
            PythonOrigin::Local(target, member) => Some((self.path(target), member)),
            PythonOrigin::External(..) => None,
        }
    }

    fn python_export(&self, start: usize, name: &str) -> Option<PythonOrigin<'_>> {
        let first = self.python_bindings(start)?;
        if first.stars.is_empty() {
            let (key, (_, binding)) = first.names.get_key_value(name)?;
            if matches!(binding, PythonBinding::OpaqueImport) {
                return None;
            }
            if matches!(binding, PythonBinding::Defined) {
                return Some(PythonOrigin::Local(start, key));
            }
        }
        // Postorder without recursion. A pending entry breaks cycles, and
        // completed entries let diamond branches reuse the same result.
        let mut work = vec![(start, name, false)];
        let mut results = HashMap::new();
        while let Some((i, member, finish)) = work.pop() {
            let Some(exports) = self.python_bindings(i) else {
                continue;
            };
            let binding = exports.names.get_key_value(member);
            let stars = exports.stars.iter().filter_map(|&(at, to)| {
                if binding.is_some_and(|(_, (explicit, _))| *explicit >= at) {
                    return None;
                }
                let source = self.python_bindings(to)?;
                source
                    .all
                    .as_ref()
                    .map_or_else(
                        || !member.starts_with('_'),
                        |all| all.iter().any(|s| s == member),
                    )
                    .then_some(to)
            });
            if !finish {
                if results.contains_key(&(i, member)) {
                    continue;
                }
                results.insert((i, member), None);
                work.push((i, member, true));
                if let Some((_, (_, PythonBinding::Forward(to, original)))) = binding {
                    work.push((*to, original.as_str(), false));
                }
                work.extend(stars.map(|to| (to, member, false)));
                continue;
            }
            // Later wildcard imports replace an explicit name only if they
            // export it. Do not guess between competing wildcard providers.
            let mut result = None;
            for to in stars {
                if let Some(target) = results.get(&(to, member)).copied().flatten() {
                    if result.replace(target).is_some_and(|prev| prev != target) {
                        return None;
                    }
                }
            }
            let origin = result.or_else(|| match binding? {
                (_, (_, PythonBinding::OpaqueImport)) => None,
                (key, (_, PythonBinding::Defined)) => Some(PythonOrigin::Local(i, key.as_str())),
                (_, (_, PythonBinding::Forward(to, original))) => {
                    results.get(&(*to, original.as_str())).copied().flatten()
                }
                (_, (_, PythonBinding::External(module, original))) => {
                    Some(PythonOrigin::External(module, original))
                }
            });
            results.insert((i, member), origin);
        }
        results.remove(&(start, name)).flatten()
    }
}
impl<'a> Modules<'a> {
    pub(super) fn index_python_path(
        &mut self,
        i: usize,
        f: &'a File,
        local: &mut structure::Index,
    ) {
        if f.language == "Python" && !f.skip {
            self.python_exports.insert(i, Default::default());
        }
        // Strict dotted Python calls accept any source root. Index
        // borrowed suffixes once instead of rescanning all repository
        // paths for each "from pkg import sub" binding.
        if let Some(path) = f.python_import_stem() {
            if f.import_extension.is_some() {
                local.push_python_alias(path, i);
            }
            for mut key in std::iter::once(path).chain(path.strip_suffix("/__init__")) {
                self.python_suffixes.insert(key);
                while let Some((_, rest)) = key.split_once('/') {
                    self.python_suffixes.insert(rest);
                    key = rest;
                }
            }
        }
    }
    pub(super) fn python_import(&self, path: &str, spec: &str) -> Option<Resolution> {
        self.python.resolve(self.inv, path, spec).or_else(|| {
            if self.in_python_package(path) {
                return None;
            }
            let sibling = clean(directory(path), &spec.replace('.', "/"));
            self.python
                .resolve(self.inv, path, &sibling.replace('/', "."))
        })
    }
}
