use super::*;

// What a Java static import makes of a call: the one static method its
// class declares directly, the external endpoint of a class outside the
// workspace, or no import edge at all, leaving the call to the name-only
// path as without the import. Inherited members, several candidates and
// owners in other languages are not judged; they take the name-only path.
pub(super) enum JavaImport<'s> {
    Target(&'s Symbol),
    External,
    NameOnly,
}

impl Calls<'_> {
    // The workspace supertypes, `extends` and `implements`, of the Java
    // classes `start`, by qualified name. A supertype resolves as Java
    // resolves it from the file that names it; a branch ends at the first
    // supertype the workspace does not declare.
    fn java_supers(&self, start: Vec<&Symbol>) -> HashSet<String> {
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
        let mut supers = HashSet::new();
        let mut queue = start;
        let mut visited = 0;
        while let Some(s) = queue.pop() {
            visited += 1;
            if visited > 64 {
                break;
            }
            // The header reader skips type-parameter bounds, annotations and
            // a sealed class's `permits` list.
            let file = if s.file_path == self.source.path {
                Some(self.source)
            } else {
                self.modules.file(&s.file_path)
            };
            let header = java_header::java_class_header(file.map_or(&s.signature, |f| {
                java_header::java_header_source(&f.content, s)
            }));
            let mut spellings = vec![];
            if let Some(class) = header.classes.first() {
                spellings.extend(class.extends.iter().cloned());
                spellings.extend(class.implements.iter().cloned());
            }
            // Java's order for a simple name: a single-type import, the file's
            // own package, then on-demand (`import base.*;`) imports.
            let simple_options = |name: &str| -> Vec<String> {
                if let Some(spec) = self
                    .type_imports
                    .specs(&s.file_path)
                    .find(|spec| spec.rsplit('.').next() == Some(name))
                {
                    return vec![spec.clone()];
                }
                let mut options = vec![qualified(package(&s.file_path), name)];
                options.extend(
                    self.type_imports
                        .specs(&s.file_path)
                        .filter_map(|spec| spec.strip_suffix(".*"))
                        .map(|package| format!("{package}.{name}")),
                );
                options
            };
            for spelling in spellings.iter().filter(|t| !t.is_empty()) {
                // A dotted name is either fully qualified or starts with a
                // type in scope, as `Outer.Base` for a nested class.
                let options = match spelling.split_once('.') {
                    None => simple_options(spelling),
                    Some((head, rest)) => std::iter::once(spelling.clone())
                        .chain(
                            simple_options(head)
                                .into_iter()
                                .map(|h| format!("{h}.{rest}")),
                        )
                        .collect(),
                };
                let found = options.into_iter().find_map(|name| {
                    let simple = name.rsplit('.').next().unwrap_or_default();
                    let next = self.global.get(simple).into_iter().flatten().find(|d| {
                        let package = package(&d.file_path);
                        // A nested class is also named through its file's
                        // top-level class: p.Outer.Base for Base in Outer.java.
                        let outer = stem(&d.file_path).rsplit('/').next().unwrap_or_default();
                        class_decl(d)
                            && (qualified(package.clone(), &d.qualified_name) == name
                                || qualified(package, &format!("{outer}.{}", d.qualified_name))
                                    == name)
                    })?;
                    Some(*next)
                });
                // Key each supertype as its members are keyed: by the package
                // and the declaration's own qualified name.
                if let Some(next) = found {
                    let key = qualified(package(&next.file_path), &next.qualified_name);
                    if supers.insert(key) {
                        queue.push(next);
                    }
                }
            }
        }
        supers
    }
    // Whether a Java method is declared `static` and not `private`, read
    // from its modifiers in the syntax tree; false for another language or
    // a file that cannot be parsed.
    fn java_direct_static(&self, member: &Symbol) -> bool {
        member.language == "Java"
            && self
                .lexical(&member.file_path)
                .and_then(|scopes| scopes.java_method(member.source_start_byte))
                .is_some_and(|m| m.is_static && !m.is_private)
    }
    // A Java static import, explicit or on demand: an edge only to the one
    // `static`, non-`private` method of that name declared directly in an
    // imported class that resolves to a workspace `.java` file; the external
    // endpoint when no imported class is in the workspace; otherwise
    // nothing, so the call takes the name-only path. A same-named method of
    // the caller's class, a class enclosing it, or a workspace supertype of
    // either shadows the import and only removes its edge; so does the
    // caller itself when it bears the called name.
    pub(super) fn java_static_import<'s>(
        &self,
        from: Option<&Symbol>,
        name: &str,
        bound: &imports::Binding<'_>,
        candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> JavaImport<'s> {
        let methods = candidates.filter(|s| s.kind == "method");
        let owner_of = |s: &Symbol| {
            let (owner, _) = s.qualified_name.rsplit_once('.')?;
            let package = self.type_imports.namespace(&s.file_path, 0);
            Some(if package.is_empty() {
                owner.to_owned()
            } else {
                format!("{package}.{owner}")
            })
        };
        if let Some(caller) = from {
            if caller.kind == "method" && caller.name == name {
                return JavaImport::NameOnly;
            }
            // The caller's class and each class enclosing it, by container.
            let mut classes: Vec<&Symbol> = vec![];
            let mut container = &caller.container_id;
            while let Some(class) = self.source.symbols.iter().find(|s| {
                &s.id == container
                    && matches!(s.kind.as_str(), "class" | "interface" | "enum" | "record")
                    && !classes.iter().any(|c| c.id == s.id)
            }) {
                classes.push(class);
                container = &class.container_id;
            }
            let enclosing: HashSet<&str> = classes.iter().map(|c| c.id.as_str()).collect();
            let supers = self.java_supers(classes);
            let shadowed = methods.clone().any(|s| {
                enclosing.contains(s.container_id.as_str())
                    || owner_of(s).is_some_and(|owner| supers.contains(&owner))
            });
            if shadowed {
                return JavaImport::NameOnly;
            }
        }
        let mut matches = vec![];
        let mut resolved = 0;
        for class in &bound.raw {
            // Each imported class by its own identity and file.
            let Some((file, ..)) = self.modules.resolve(&self.source.path, class) else {
                continue;
            };
            resolved += 1;
            let path = self.modules.path(file);
            if !path.ends_with(".java") {
                return JavaImport::NameOnly;
            }
            let simple = class.rsplit('.').next().unwrap_or(class);
            matches.extend(methods.clone().filter(|s| {
                s.file_path == path
                    && s.qualified_name
                        .rsplit_once('.')
                        .is_some_and(|(owner, _)| owner.rsplit('.').next() == Some(simple))
                    && self.java_direct_static(s)
            }));
        }
        match (resolved, &matches[..]) {
            (0, _) => JavaImport::External,
            (n, [to]) if n == bound.raw.len() => JavaImport::Target(to),
            _ => JavaImport::NameOnly,
        }
    }
}
