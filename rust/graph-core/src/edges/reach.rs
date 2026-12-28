//! Reject a C# name-only method candidate only with a complete account of
//! the caller's class, its enclosing classes and their bases. The fast and
//! full resolvers share this index and differ only in which candidates they
//! already consider.
use super::*;
use crate::syntax::bare_calls::{Facts, Header};
use std::cell::OnceCell;

#[cfg(test)]
mod tests;

fn facts(file: &File) -> Option<&Facts> {
    file.facts.as_deref()?.bare_calls.as_deref()
}

#[derive(Default)]
struct Class<'a> {
    name: &'a str,
    parts: Vec<(&'a File, &'a Header)>,
    outer: Option<usize>,
    unknown: bool,
    // Cache both answers, including "cannot decide". Every partial
    // declaration shares one slot, regardless of which file calls first.
    reach: OnceCell<Option<HashSet<usize>>>,
}

#[derive(Default)]
pub(super) struct Index<'a> {
    classes: Vec<Class<'a>>,
    owners: HashMap<&'a str, usize>,
    names: HashMap<(&'a str, usize), Option<usize>>,
    paths: HashMap<(String, usize), usize>,
    aliases: HashSet<&'a str>,
    project_aliases: HashSet<String>,
    markup: HashSet<String>,
    statics: HashSet<String>,
    unread: bool,
}

impl<'a> Index<'a> {
    pub(super) fn new(inv: &'a Inventory, imports: &type_imports::Index<'_>) -> Self {
        let mut index = Self::default();
        if !inv.files.iter().any(|f| f.language == "C#") {
            return index;
        }
        let failed: HashSet<_> = inv.failures.iter().map(|d| d.file_path.as_str()).collect();
        for (path, bytes) in &inv.manifests {
            if path.rsplit('/').next() == Some("Directory.Build.props") {
                index.project(path, bytes);
            }
        }
        for file in &inv.files {
            match file.language.as_str() {
                "C#" => index.add_file(file, imports, failed.contains(file.path.as_str())),
                "Razor" | "XAML" => {
                    // Razor generates the type from the file stem. XAML can
                    // use an entirely different name in its x:Class directive.
                    let stem = file
                        .path
                        .rsplit('/')
                        .next()
                        .and_then(|f| f.rsplit_once('.'));
                    if let Some((name, _)) = stem {
                        index.markup.insert(name.to_owned());
                    }
                    if file.language == "XAML" {
                        match crate::dotnet::csharp_inputs(&file.path, &file.content, true) {
                            Some((Some(name), _, _)) => {
                                if let Some(short) = name.rsplit('.').next() {
                                    index.markup.insert(short.to_owned());
                                }
                            }
                            None => {
                                index.markup.insert(String::new());
                            }
                            _ => {}
                        }
                    }
                }
                _ if extension(&file.path).eq_ignore_ascii_case("csproj") => {
                    index.project(&file.path, &file.content);
                }
                _ => {}
            }
        }
        index
    }

    fn project(&mut self, path: &str, bytes: &[u8]) {
        match crate::dotnet::csharp_inputs(path, bytes, false) {
            Some((_, statics, aliases)) => {
                self.project_aliases.extend(aliases);
                for name in statics {
                    self.global_static(&name);
                }
            }
            None => self.unread = true,
        }
    }

    fn global_static(&mut self, path: &str) {
        let path = path.strip_prefix("global::").unwrap_or(path);
        if path.is_empty()
            || !path
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        {
            self.unread = true;
        } else if let Some(name) = path.rsplit('.').next() {
            self.statics.insert(name.to_owned());
        }
    }

    fn add_file(&mut self, file: &'a File, imports: &type_imports::Index<'_>, failed: bool) {
        let syntax = facts(file);
        if let Some(f) = syntax {
            self.aliases.extend(f.aliases.iter().map(String::as_str));
            for name in &f.global_statics {
                self.global_static(name);
            }
        } else if re!(r"\bglobal\s+using\b").is_match(&String::from_utf8_lossy(&file.content)) {
            self.unread = true;
        }
        let mut outer = Vec::<(usize, usize)>::new();
        // Symbol order is not lexical when declarations share a line.
        let mut types: Vec<_> = file.symbols.iter().filter(|s| is_type(s)).collect();
        types.sort_unstable_by_key(|s| s.source_start_byte);
        for ty in types {
            let Some(path) = imports.type_path(&ty.id) else {
                continue;
            };
            let header = syntax.and_then(|f| {
                let i = f
                    .headers
                    .binary_search_by_key(&ty.source_start_byte, |h| h.start)
                    .ok()?;
                f.headers.get(i)
            });
            let key = (path.replace('@', ""), header.map_or(0, |h| h.arity));
            let name = ty.name.trim_start_matches('@');
            let short = (name, key.1);
            let id = *self.paths.entry(key).or_insert_with(|| {
                let id = self.classes.len();
                self.classes.push(Class {
                    name,
                    ..Default::default()
                });
                self.names
                    .entry(short)
                    .and_modify(|n| *n = None)
                    .or_insert(Some(id));
                id
            });
            self.owners.insert(&ty.id, id);
            while outer
                .last()
                .is_some_and(|&(end, _)| end <= ty.source_start_byte)
            {
                outer.pop();
            }
            let enclosing = outer.last().map(|&(_, i)| i);
            let class = &mut self.classes[id];
            class.unknown |= failed
                || header.is_none()
                || !class.parts.is_empty()
                    && (class.outer != enclosing
                        || !class.parts[0].1.partial
                        || !header.is_some_and(|h| h.partial));
            class.outer = enclosing;
            if let Some(header) = header {
                class.parts.push((file, header));
                outer.push((header.end, id));
            }
        }
    }

    fn base(
        &self,
        file: &File,
        at: usize,
        spelling: &str,
        arity: usize,
        imports: &type_imports::Index<'_>,
    ) -> Option<usize> {
        let root = spelling.split('.').next()?;
        if self.project_aliases.contains(root) {
            return None;
        }
        let qualified;
        let path = if self.aliases.contains(root) {
            let target = imports.csharp_alias(file, at, root)?;
            qualified = format!("{target}{}", &spelling[root.len()..]);
            qualified.as_str()
        } else {
            spelling
        };
        if path.contains('.') {
            self.paths.get(&(path.to_owned(), arity)).copied()
        } else {
            self.names.get(&(path, arity)).copied().flatten()
        }
    }

    fn compute(&self, owner: usize, imports: &type_imports::Index<'_>) -> Option<HashSet<usize>> {
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        let mut outer = Some(owner);
        while let Some(id) = outer {
            if !seen.insert(id) {
                return None;
            }
            pending.push(id);
            outer = self.classes[id].outer;
        }
        while let Some(id) = pending.pop() {
            let class = &self.classes[id];
            if class.unknown {
                return None;
            }
            for &(file, header) in &class.parts {
                if header.partial && (self.markup.contains("") || self.markup.contains(class.name))
                {
                    return None;
                }
                for (spelling, arity) in header.bases.as_ref()? {
                    let base = self.base(file, header.start, spelling, *arity, imports)?;
                    if seen.insert(base) {
                        pending.push(base);
                    }
                }
            }
        }
        Some(seen)
    }
}

impl Calls<'_> {
    pub(super) fn bare_reaches(&self, from: Option<&Symbol>, name: &str, to: &Symbol) -> bool {
        if self.source.language != "C#"
            || to.language != "C#"
            || to.kind != "method"
            || self.reach.unread
            || self.bindings.contains_key(name)
        {
            return true;
        }
        let Some(from) = from else { return true };
        if from.container_id == to.container_id {
            return true;
        }
        let Some(&owner) = self.reach.owners.get(from.container_id.as_str()) else {
            return true;
        };
        let Some(&target) = self.reach.owners.get(to.container_id.as_str()) else {
            return true;
        };
        if owner == target || self.reach.classes[target].unknown {
            return true;
        }
        let Some(f) = facts(self.source) else {
            return true;
        };
        if f.local_static
            || !f.plain(
                &self.source.content,
                from.source_start_byte,
                from.source_end_byte,
                name,
            )
        {
            return true;
        }
        if !self.reach.statics.is_empty() {
            let Some(path) = self.type_imports.type_path(&to.container_id) else {
                return true;
            };
            if path
                .rsplit('.')
                .next()
                .is_none_or(|name| self.reach.statics.contains(name))
            {
                return true;
            }
        }
        self.reach.classes[owner]
            .reach
            .get_or_init(|| self.reach.compute(owner, self.type_imports))
            .as_ref()
            .is_none_or(|set| set.contains(&target))
    }
}
