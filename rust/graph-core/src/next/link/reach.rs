//! Reject a C# name-only method candidate only with a complete account of
//! the caller's class, its enclosing classes and their bases. The fast and
//! full resolvers share this index and differ only in which candidates they
//! already consider.
use super::*;
use crate::syntax::bare_calls::{Facts, Header};
use std::borrow::Cow;
use std::cell::OnceCell;

fn facts(file: &File) -> Option<&Facts> {
    file.facts
        .as_deref()?
        .bare_calls
        .as_deref()
        .filter(|f| !f.unreadable)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Base {
    Local(usize),
    External,
}

// Recognize common .NET bases only by resolved framework name and arity.
// Absence from the repository alone cannot rule out a generated base. A
// declaration in the repository takes precedence even in a System namespace.
fn framework_base(path: &str, arity: usize) -> bool {
    let Some((namespace, name)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        (namespace, name, arity),
        (
            "System",
            "Object"
                | "Attribute"
                | "Exception"
                | "IDisposable"
                | "IAsyncDisposable"
                | "IComparable"
                | "ICloneable"
                | "IFormattable",
            0
        ) | (
            "System",
            "IEquatable" | "IComparable" | "IProgress" | "IObservable" | "IObserver",
            1
        ) | (
            "System.Collections",
            "IEnumerable" | "IEnumerator" | "ICollection" | "IList" | "IDictionary",
            0
        ) | (
            "System.Collections.Generic",
            "List"
                | "HashSet"
                | "IEnumerable"
                | "IEnumerator"
                | "ICollection"
                | "IList"
                | "ISet"
                | "IReadOnlyCollection"
                | "IReadOnlyList"
                | "IReadOnlySet"
                | "IComparer"
                | "IEqualityComparer",
            1
        ) | (
            "System.Collections.Generic",
            "Dictionary" | "IDictionary" | "IReadOnlyDictionary",
            2
        ) | (
            "System.Collections.ObjectModel",
            "Collection" | "ReadOnlyCollection" | "ObservableCollection",
            1
        ) | (
            "System.ComponentModel",
            "Component" | "INotifyPropertyChanged" | "INotifyPropertyChanging",
            0
        ) | ("System.Data", "DataSet" | "DataTable" | "DataRow", 0)
            | ("System.IO", "Stream" | "TextReader" | "TextWriter", 0)
            | ("System.Runtime.Serialization", "ISerializable", 0)
    )
}

#[derive(Default)]
struct Class<'a> {
    name: &'a str,
    scope: Cow<'a, str>,
    parts: Vec<(&'a File, &'a Header)>,
    outer: Option<usize>,
    has_bases: bool,
    interface: bool,
    unknown: bool,
    // Cache both answers, including "cannot decide". Every partial
    // declaration shares one slot, regardless of which file calls first.
    reach: OnceCell<Option<HashSet<usize>>>,
    // Only needed if a discarded match has a potential replacement.
    // None for a name means it is shadowed, ambiguous or inaccessible.
    replacements: OnceCell<Option<HashMap<String, Option<usize>>>>,
}

#[derive(Default)]
pub(super) struct Index<'a> {
    classes: Vec<Class<'a>>,
    owners: HashMap<&'a str, usize>,
    partial_headers: HashMap<(usize, &'a str), Vec<&'a Header>>,
    paths: HashMap<(String, usize), usize>,
    inherited_qualifiers: HashSet<&'a str>,
    aliases: HashSet<&'a str>,
    project_aliases: HashSet<String>,
    markup: HashSet<String>,
    unread_markup: bool,
    statics: HashSet<String>,
    unread: bool,
}

impl<'a> Index<'a> {
    pub(super) fn new(inv: &'a Inventory, imports: &'a type_imports::Index<'_>) -> Self {
        let mut index = Self::default();
        if !inv.files.iter().any(|f| f.language == "C#") {
            return index;
        }
        let failed: HashSet<_> = inv.failures.iter().map(|d| d.file_path.as_str()).collect();
        for (path, bytes) in &inv.manifests {
            if matches!(
                path.rsplit('/').next(),
                Some("Directory.Build.props" | "Directory.Build.targets")
            ) {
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
                            Some(input) => {
                                if let Some(short) = input
                                    .class
                                    .as_deref()
                                    .and_then(|name| name.rsplit('.').next())
                                {
                                    index.markup.insert(short.to_owned());
                                }
                            }
                            None => index.unread_markup = true,
                        }
                    }
                }
                _ if extension(&file.path).eq_ignore_ascii_case("csproj") => {
                    index.project(&file.path, &file.content);
                }
                _ => {}
            }
        }
        index.inherited_qualifiers = index
            .classes
            .iter()
            .filter(|c| c.has_bases || c.unknown || index.has_markup(c))
            .map(|c| c.name)
            .collect();
        index
    }

    fn project(&mut self, path: &str, bytes: &[u8]) {
        match crate::dotnet::csharp_inputs(path, bytes, false) {
            Some(input) => {
                self.unread |= input.unknown_imports;
                self.project_aliases.extend(input.aliases);
                for name in input.usings {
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

    fn add_file(&mut self, file: &'a File, imports: &'a type_imports::Index<'_>, failed: bool) {
        let syntax = facts(file);
        if let Some(f) = syntax {
            self.unread |= f.escaped_types;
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
            let id = *self.paths.entry(key).or_insert_with(|| {
                let id = self.classes.len();
                let scope = path.rsplit_once('.').map_or("", |(scope, _)| scope);
                self.classes.push(Class {
                    name,
                    interface: ty.kind == "interface",
                    scope: if scope.contains('@') {
                        Cow::Owned(scope.replace('@', ""))
                    } else {
                        Cow::Borrowed(scope)
                    },
                    ..Default::default()
                });
                id
            });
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
                self.owners.insert(&ty.id, id);
                if header.partial {
                    self.partial_headers
                        .entry((id, &file.path))
                        .or_default()
                        .push(header);
                }
                class.has_bases |= header.bases.as_ref().is_none_or(|bases| !bases.is_empty());
                class.parts.push((file, header));
                outer.push((header.end, id));
            }
        }
    }

    // A same-line namesake can have the wrong container ID. Verify the
    // span in the member's file, even when structural resolution anchored
    // all partial members to a declaration in another file.
    fn owner(&self, member: &Symbol) -> Option<usize> {
        let &id = self.owners.get(member.container_id.as_str())?;
        let header = match self.classes[id].parts.as_slice() {
            [(file, header)] if file.path == member.file_path => *header,
            _ => {
                let parts = self.partial_headers.get(&(id, member.file_path.as_str()))?;
                let after = parts.partition_point(|h| h.start <= member.source_start_byte);
                *parts.get(after.checked_sub(1)?)?
            }
        };
        (header.start <= member.source_start_byte && member.source_end_byte <= header.end)
            .then_some(id)
    }

    fn absolute(&self, path: &str, arity: usize) -> Option<Base> {
        if let Some(&id) = self.paths.get(&(path.to_owned(), arity)) {
            return Some(Base::Local(id));
        }
        framework_base(path, arity).then_some(Base::External)
    }

    fn base(
        &self,
        class: &Class<'_>,
        file: &File,
        at: usize,
        spelling: &str,
        arity: usize,
        imports: &type_imports::Index<'_>,
    ) -> Option<Base> {
        if let Some(path) = spelling.strip_prefix("global::") {
            return self.absolute(path, arity);
        }
        // The declaration (possibly another part or an ancestor in another
        // file) may see nested types through a static import or an enclosing
        // type's inherited members. Either can shadow a namespace or alias.
        if facts(file)?.local_static || !self.statics.is_empty() {
            return None;
        }
        let mut enclosing = class.outer;
        while let Some(id) = enclosing {
            let parent = &self.classes[id];
            if parent.unknown || parent.has_bases || self.has_markup(parent) {
                return None;
            }
            enclosing = parent.outer;
        }
        let root = spelling.split('.').next()?;
        if self.project_aliases.contains(root) {
            return None;
        }
        let expanded;
        let spelling = if self.aliases.contains(root) {
            let target = imports.csharp_alias(file, at, root)?;
            expanded = format!("{target}{}", &spelling[root.len()..]);
            expanded.as_str()
        } else {
            spelling
        };
        // In Parent.Nested, Parent may itself inherit Nested. An apparent
        // path in another namespace is insufficient to rule that out.
        if spelling.rsplit_once('.').is_some_and(|(prefix, _)| {
            prefix
                .split('.')
                .any(|name| self.inherited_qualifiers.contains(name))
        }) {
            return None;
        }
        // Even a dotted base may be relative. Consider enclosing types,
        // namespace prefixes and visible imports. Conflicting paths leave
        // the entire caller unjudged instead of guessing which one wins.
        let mut found = self.absolute(spelling, arity);
        let enclosing = std::iter::successors(Some(class.scope.as_ref()), |s| {
            s.rsplit_once('.').map(|(p, _)| p)
        });
        for prefix in enclosing
            .filter(|s| !s.is_empty())
            .chain(imports.csharp_opened(&file.path, at))
        {
            let path = format!("{prefix}.{spelling}");
            let Some(base) = self.absolute(&path, arity) else {
                continue;
            };
            if found.is_some_and(|other| other != base) {
                return None;
            }
            found = Some(base);
        }
        found
    }

    fn has_markup(&self, class: &Class<'_>) -> bool {
        class
            .parts
            .first()
            .is_some_and(|(_, header)| header.partial)
            && (self.unread_markup || self.markup.contains(class.name))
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
            if class.unknown || self.has_markup(class) {
                return None;
            }
            for &(file, header) in &class.parts {
                for (spelling, arity) in header.bases.as_ref()? {
                    let Base::Local(base) =
                        self.base(class, file, header.start, spelling, *arity, imports)?
                    else {
                        continue;
                    };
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
    // Replacing a wrong edge requires more evidence than keeping an
    // existing one. Include fields, events, properties and other members
    // that can hide a method without being direct-call candidates.
    fn replacement_members(&self, owner: usize) -> Option<HashMap<String, Option<usize>>> {
        use crate::syntax::lexical::Access;
        let classes = &self.reach.classes;
        let reached = classes[owner].reach.get()?.as_ref()?;
        let enclosing: HashSet<_> =
            std::iter::successors(Some(owner), |&i| classes[i].outer).collect();
        let mut members = HashMap::new();
        for &id in reached {
            let class = &classes[id];
            for &(file, header) in &class.parts {
                if facts(file)?.escaped_identifiers {
                    return None;
                }
                let scopes = self.lexical(&file.path)?;
                let declared = scopes.container(class.name, header.start)?;
                if declared.file_local {
                    return None;
                }
                for property in &declared.properties {
                    members.insert(property.clone(), None);
                }
                for m in &declared.members {
                    let visible = if enclosing.contains(&id) {
                        id == owner || m.is_static
                    } else {
                        !class.interface && m.access != Access::Private
                    };
                    let available = visible && !m.explicit && !m.conditional && !m.nested;
                    members
                        .entry(m.name.clone())
                        .and_modify(|slot| *slot = None)
                        .or_insert(available.then_some(id));
                }
            }
        }
        Some(members)
    }

    pub(super) fn bare_replacement<'s>(
        &self,
        from: Option<&Symbol>,
        name: &str,
        candidates: impl Iterator<Item = &'s Symbol>,
    ) -> Option<&'s Symbol> {
        let mut chosen = None;
        for to in candidates {
            // Unknown candidates block uniqueness in either iteration order.
            if self.bare_reaches(from, name, to)? && chosen.replace(to).is_some() {
                return None;
            }
        }
        let to = chosen?;
        let from = from?;
        let name = name.trim_start_matches('@');
        let scopes = self.lexical(&from.file_path)?;
        if scopes.declares_in(name, &(from.source_start_byte..from.source_end_byte)) {
            return None;
        }
        let owner = self.reach.owner(from)?;
        let members = self.reach.classes[owner]
            .replacements
            .get_or_init(|| self.replacement_members(owner))
            .as_ref()?;
        (*members.get(name)? == Some(self.reach.owner(to)?)).then_some(to)
    }

    // None preserves an existing match but cannot justify a new one.
    pub(super) fn bare_reaches(
        &self,
        from: Option<&Symbol>,
        name: &str,
        to: &Symbol,
    ) -> Option<bool> {
        if self.source.language != "C#"
            || to.language != "C#"
            || to.kind != "method"
            || self.reach.unread
            || self.bindings.contains_key(name)
        {
            return None;
        }
        let from = from?;
        if from.container_id == to.container_id && from.file_path == to.file_path {
            return Some(true);
        }
        let owner = self.reach.owner(from)?;
        let target = self.reach.owner(to)?;
        if self.reach.classes[target].unknown {
            return None;
        }
        let f = facts(self.source)?;
        if f.local_static
            || !f.plain(
                &self.source.content,
                from.source_start_byte,
                from.source_end_byte,
                name,
            )
        {
            return None;
        }
        if self.reach.statics.contains(self.reach.classes[target].name) {
            return None;
        }
        self.reach.classes[owner]
            .reach
            .get_or_init(|| self.reach.compute(owner, self.type_imports))
            .as_ref()
            .map(|set| set.contains(&target))
    }
}

#[cfg(test)]
#[path = "../../edges/reach/tests.rs"]
mod tests;
