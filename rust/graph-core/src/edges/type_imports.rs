//! Type lookup shared by signature, inheritance, constructor and receiver edges.
//! A constrained lookup that misses must not fall back to a workspace namesake.
use super::*;

#[derive(Default)]
pub(super) struct Index<'a> {
    scopes: HashMap<&'a str, Scope>,
    names: HashMap<&'a str, String>,
}

#[derive(Default)]
struct Scope {
    namespace: String,
    imports: HashMap<String, Vec<String>>,
    opened: HashSet<String>,
}

pub(super) enum Choice<'a> {
    Unconstrained,
    Bound(&'a Symbol),
    Blocked,
}

impl<'a> Choice<'a> {
    pub(super) fn or_else(
        self,
        otherwise: impl FnOnce() -> Option<&'a Symbol>,
    ) -> Option<&'a Symbol> {
        match self {
            Self::Bound(s) => Some(s),
            Self::Blocked => None,
            Self::Unconstrained => otherwise(),
        }
    }
}

impl Scope {
    fn parse(file: &File) -> Self {
        let mut scope = Scope::default();
        let (namespace, import) = match file.language.as_str() {
            "Java" => (
                re!(r"\bpackage\s+([\w.]+)\s*;"),
                re!(r"\bimport\s+(?:static\s+)?([\w.]+(?:\.\*)?)\s*;"),
            ),
            "PHP" => (
                re!(r"(?i)\bnamespace\s+([\w\\]+)\s*[;{]"),
                re!(r"(?i)\buse\s+([\w\\]+)\s*;"),
            ),
            "C#" => (
                re!(r"\bnamespace\s+([\w.]+)\s*[;{]"),
                re!(r"\busing\s+([\w.]+)\s*;"),
            ),
            _ => return scope,
        };
        let text = resolver::masked(&String::from_utf8_lossy(&file.content));
        let normalize = |name: &str| name.trim_start_matches('\\').replace('\\', ".");
        if let Some(c) = namespace.captures(&text) {
            scope.namespace = normalize(&c[1]);
        }
        for c in import.captures_iter(&text) {
            let path = normalize(&c[1]);
            if file.language == "C#" || path.ends_with(".*") {
                scope.opened.insert(path.trim_end_matches(".*").to_owned());
            } else {
                let name = path.rsplit('.').next().unwrap();
                scope.imports.entry(name.to_owned()).or_default().push(path);
            }
        }
        scope
    }
}

impl<'a> Index<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let mut this = Self::default();
        for file in &inv.files {
            if !matches!(file.language.as_str(), "Java" | "C#" | "PHP" | "Swift") {
                continue;
            }
            let scope = Scope::parse(file);
            // A nested class's emitted short name omits its outer type. Use
            // declaration spans, including when both are on the same line.
            let mut types: Vec<_> = file.symbols.iter().filter(|s| is_type(s)).collect();
            types.sort_unstable_by_key(|s| s.source_start_byte);
            let mut owners: Vec<(usize, String)> = vec![];
            for ty in types {
                while owners
                    .last()
                    .is_some_and(|(end, _)| *end <= ty.source_start_byte)
                {
                    owners.pop();
                }
                let prefix = owners.last().map_or(&scope.namespace, |(_, name)| name);
                let name = if prefix.is_empty() {
                    ty.name.clone()
                } else {
                    format!("{prefix}.{}", ty.name)
                };
                owners.push((ty.source_end_byte, name.clone()));
                this.names.insert(&ty.id, name);
            }
            this.scopes.insert(&file.path, scope);
        }
        this
    }

    pub(super) fn choose<'s>(
        &self,
        file: &File,
        spelling: &str,
        bindings: &imports::Bindings<'_>,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Choice<'s> {
        use Choice::*;
        let lang = file.language.as_str();
        if !matches!(
            lang,
            "Java" | "C#" | "PHP" | "Swift" | "TypeScript" | "Python"
        ) {
            return Unconstrained;
        }
        let root = spelling.split('.').next().unwrap();
        if let Some(binding) = bindings.get(root) {
            if matches!(lang, "TypeScript" | "Python") {
                return best(
                    &file.path,
                    candidates.filter(|s| {
                        if lang == "TypeScript" {
                            // A bare npm specifier is not a local filename suffix.
                            return binding.resolved.contains(s.file_path.as_str())
                                && binding.matches_call(&file.path, &s.file_path);
                        }
                        let base = stem(&s.file_path);
                        let base = base.strip_suffix("/__init__").unwrap_or(base);
                        binding.resolved.contains(s.file_path.as_str())
                            || binding.raw.iter().any(|spec| {
                                if spec.starts_with('.') {
                                    return binding.matches(&file.path, &s.file_path);
                                }
                                let suffix = spec.replace('.', "/");
                                base.strip_suffix(&suffix)
                                    .is_some_and(|p| p.is_empty() || p.ends_with('/'))
                            })
                    }),
                );
            }
        }
        if let Some(scope) = self.scopes.get(file.path.as_str()) {
            let path = |s: &'s Symbol| self.names.get(s.id.as_str()).map(String::as_str);
            if let Some(imports) = scope.imports.get(root) {
                if imports.iter().any(|i| i != &imports[0]) {
                    return Blocked;
                }
                return best(
                    &file.path,
                    candidates.filter(|s| {
                        path(s).is_some_and(|p| {
                            imports
                                .iter()
                                .any(|i| p.strip_prefix(i) == Some(&spelling[root.len()..]))
                        })
                    }),
                );
            }
            if spelling.contains('.') {
                return best(
                    &file.path,
                    candidates.filter(|s| {
                        path(s).is_some_and(|p| {
                            p == spelling
                                || p.strip_suffix(spelling)
                                    .and_then(|p| p.strip_suffix('.'))
                                    .is_some_and(|prefix| {
                                        prefix == scope.namespace || scope.opened.contains(prefix)
                                    })
                        })
                    }),
                );
            }
            if !scope.opened.is_empty() || !scope.namespace.is_empty() {
                let in_ns =
                    |s: &'s Symbol| path(s).and_then(|p| p.rsplit_once('.').map(|(ns, _)| ns));
                let same = candidates
                    .clone()
                    .filter(|s| in_ns(s) == Some(&scope.namespace));
                if same.clone().next().is_some() {
                    return best(&file.path, same);
                }
                let imported = candidates
                    .clone()
                    .filter(|s| in_ns(s).is_some_and(|n| scope.opened.contains(n)));
                if let Some(first) = imported.clone().next() {
                    // Project proximity only distinguishes copies of the same
                    // import. It cannot decide between two open namespaces.
                    if imported.clone().any(|s| in_ns(s) != in_ns(first)) {
                        return Blocked;
                    }
                    return best(&file.path, imported);
                }
            }
        }
        if candidates.clone().nth(1).is_some() {
            let mut local = candidates.filter(|s| s.file_path == file.path);
            return match (local.next(), local.next()) {
                (Some(_), None) => Unconstrained,
                _ => Blocked,
            };
        }
        Unconstrained
    }
}

// An identical import path may exist in separate project trees. Only a
// strictly longer shared directory prefix can break that tie.
fn best<'s>(from: &str, candidates: impl Iterator<Item = &'s Symbol>) -> Choice<'s> {
    let mut result = Choice::Blocked;
    let mut depth = None;
    for s in candidates {
        let common = directory(from)
            .split('/')
            .filter(|part| !part.is_empty())
            .zip(directory(&s.file_path).split('/'))
            .take_while(|(a, b)| a == b)
            .count();
        if depth == Some(common) {
            result = Choice::Blocked;
        } else if depth.is_none_or(|d| common > d) {
            depth = Some(common);
            result = Choice::Bound(s);
        }
    }
    result
}

impl<'a> Calls<'a> {
    // Only constrain a constructor when the name actually denotes a type.
    // Function calls retain their lexical and overload rules in both profiles.
    pub(super) fn constructor(
        &self,
        name: &str,
        eligible: impl Fn(&&Symbol) -> bool + Clone,
    ) -> Choice<'a> {
        let candidates = self
            .global
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(eligible)
            .filter(|s| {
                s.language == self.source.language || js(&s.language) && js(&self.source.language)
            });
        if candidates.clone().next().is_none() || candidates.clone().any(|s| !is_type(s)) {
            return Choice::Unconstrained;
        }
        self.type_imports
            .choose(self.source, name, self.bindings, candidates)
    }
}

#[cfg(test)]
mod tests;
