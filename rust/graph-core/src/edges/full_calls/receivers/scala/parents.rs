//! Resolve Scala parent names once, while building the shared hierarchy.
use super::*;

#[derive(Default)]
pub(in crate::edges::full_calls) struct Parents<'a> {
    declarations: HashMap<&'a str, (&'a Declaration, &'a Imports)>,
    // A qualified name alone does not distinguish a declaration in the
    // current compilation unit from a namesake in another JVM file.
    names: HashMap<String, Vec<(&'a Symbol, bool)>>,
}

fn qualified(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}.{name}")
    }
}

fn scopes(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |s| {
        (!s.is_empty()).then(|| s.rsplit_once('.').map_or("", |(outer, _)| outer))
    })
}

impl<'a> Parents<'a> {
    pub(in crate::edges::full_calls) fn new(
        inv: &'a Inventory,
        imports: &type_imports::Index<'_>,
    ) -> Self {
        let mut result = Self::default();
        if !inv.files.iter().any(|file| file.language == "Scala") {
            return result;
        }
        for file in inv.files.iter().filter(|file| jvm(&file.language)) {
            for symbol in file.symbols.iter().filter(|s| is_type(s)) {
                let (name, packaged) = if let Exclusions::ScalaCalls(facts) = &file.call_exclusions
                {
                    let Some(decl) = facts.types.get(&symbol.source_start_byte) else {
                        continue;
                    };
                    result
                        .declarations
                        .insert(&symbol.id, (decl, &facts.imports));
                    if decl.singleton {
                        continue;
                    }
                    (decl.path.as_str(), decl.in_package)
                } else {
                    if file.language == "Scala" {
                        continue;
                    }
                    let Some(path) = imports.type_path(&symbol.id) else {
                        continue;
                    };
                    (
                        path,
                        !imports
                            .namespace(&file.path, symbol.source_start_byte)
                            .is_empty(),
                    )
                };
                result
                    .names
                    .entry(name.to_owned())
                    .or_default()
                    .push((symbol, packaged));
            }
        }
        result
    }

    pub(in crate::edges::full_calls) fn bases(&self, from: &Symbol) -> Vec<(String, Option<bool>)> {
        let Some((decl, _)) = self.declarations.get(from.id.as_str()) else {
            return Vec::new();
        };
        decl.parents
            .iter()
            .flatten()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), Some(i == 0 || from.kind == "trait")))
            .collect()
    }

    // Distinguish an absent key (continue outward) from ambiguity (stop).
    fn get(&self, key: &str, file: &str, packaged: bool) -> Option<Option<&'a Symbol>> {
        // Even a nested type in the empty package is inaccessible from
        // a named package, whether or not the name has a qualifier.
        let mut visible = self
            .names
            .get(key)?
            .iter()
            .filter(|(_, named)| !packaged || *named)
            .map(|(s, _)| *s);
        let mut here = visible.clone().filter(|s| s.file_path == file);
        if let Some(first) = here.next() {
            return Some(here.next().is_none().then_some(first));
        }
        let first = visible.next()?;
        Some(visible.next().is_none().then_some(first))
    }

    pub(in crate::edges::full_calls) fn resolve(
        &self,
        from: &Symbol,
        name: &str,
    ) -> Option<&'a Symbol> {
        let &(decl, imports) = self.declarations.get(from.id.as_str())?;
        let get = |key: &str| self.get(key, &from.file_path, decl.in_package);
        let root = name.split('.').next()?;
        let suffix = &name[root.len()..];
        for scope in scopes(&decl.path).skip(1) {
            let local = get(&qualified(scope, name));
            // A declaration in this compilation unit hides the import. A
            // same-package sibling in another file has lower precedence.
            if local
                .flatten()
                .is_some_and(|s| s.file_path == from.file_path)
            {
                return local.flatten();
            }
            let imported = |path: &str| scopes(scope).find_map(|s| get(&qualified(s, path)));
            let visible = |key: &str| {
                imports
                    .get(&qualified(scope, key))
                    .into_iter()
                    .flatten()
                    .filter(|i| i.start < decl.start && !i.excluded.iter().any(|x| x == root))
                    .map(|i| &i.target)
            };
            let mut explicit = visible(root);
            if let Some(target) = explicit.next() {
                if explicit.any(|other| other != target) {
                    return None;
                }
                return imported(&format!("{target}{suffix}")).flatten();
            }
            let mut wildcard = None;
            for prefix in visible("*") {
                if let Some(found) = imported(&qualified(prefix, name)) {
                    let candidate = found?;
                    if wildcard.is_some_and(|s: &Symbol| s.id != candidate.id) {
                        return None;
                    }
                    wildcard = Some(candidate);
                }
            }
            if wildcard.is_some() {
                return wildcard;
            }
            if let Some(found) = local {
                return found;
            }
        }
        None
    }
}
