use super::*;
use crate::syntax::lexical::{JavaAccess, JavaModifiers};

// A Java supertype: whether it is an interface, and the packages of the
// classes that inherit through to it, innermost first.
pub(super) struct JavaSuper {
    interface: bool,
    path: Vec<String>,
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
        let binding = self.bindings.get(name).or_else(|| {
            (self.source.language == "Java")
                .then(|| self.bindings.get(imports::JAVA_STATIC_ON_DEMAND))
                .flatten()
        });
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
    // by qualified name, each marked when it is an interface and with the
    // packages of the classes that inherit through to it. A supertype
    // resolves as Java resolves it from the file that names it; a branch
    // ends at the first supertype the workspace does not declare. Only
    // `extends` is followed unless `interfaces` asks for `implements` too.
    fn java_supers(
        &self,
        class: &str,
        files: &HashSet<&str>,
        interfaces: bool,
    ) -> HashMap<String, JavaSuper> {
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
        let mut queue: Vec<(&Symbol, Vec<String>)> = self
            .global
            .get(class)
            .into_iter()
            .flatten()
            .find(|s| class_decl(s) && files.contains(s.file_path.as_str()))
            .map(|s| (*s, vec![]))
            .into_iter()
            .collect();
        let mut visited = 0;
        while let Some((s, path)) = queue.pop() {
            visited += 1;
            if visited > 64 {
                break;
            }
            // The header reader skips type-parameter bounds, annotations and
            // a sealed class's `permits` list.
            let header = java_header::java_class_header(&s.signature);
            let mut spellings = vec![];
            if let Some(class) = header.classes.first() {
                spellings.extend(class.extends.iter().cloned());
                if interfaces {
                    spellings.extend(class.implements.iter().cloned());
                }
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
                    let mut through = path.clone();
                    through.push(package(&s.file_path));
                    if !supers.contains_key(&key) {
                        supers.insert(
                            key,
                            JavaSuper {
                                interface: next.kind == "interface",
                                path: through.clone(),
                            },
                        );
                        queue.push((next, through));
                    }
                }
            }
        }
        supers
    }
    // The supertype a Java member belongs to, when it can be inherited at
    // all: never a private member, nor an interface's static method (its
    // abstract and default methods are, even into an abstract class). Access
    // along the way is java_access's question.
    fn java_member_of<'s>(
        &self,
        member: &Symbol,
        supers: &'s HashMap<String, JavaSuper>,
    ) -> Option<&'s JavaSuper> {
        // The owner first: only a real super-member is parsed for modifiers.
        let (owner, _) = member.qualified_name.rsplit_once('.')?;
        let package = self.type_imports.namespace(&member.file_path, 0);
        let owner = if package.is_empty() {
            owner.to_owned()
        } else {
            format!("{package}.{owner}")
        };
        let sup = supers.get(&owner)?;
        let modifiers = self.java_modifiers(member)?;
        let inherited =
            modifiers.access != JavaAccess::Private && (!sup.interface || !modifiers.is_static);
        inherited.then_some(sup)
    }
    // A Java member's modifiers: from the syntax tree for Java (None when
    // the file cannot be parsed), from the signature for another JVM
    // language, which has no Java modifiers to read.
    fn java_modifiers(&self, member: &Symbol) -> Option<JavaModifiers> {
        if member.language == "Java" {
            return self
                .lexical(&member.file_path)
                .and_then(|scopes| scopes.java_method(member.source_start_byte));
        }
        let head = member.signature.split('(').next().unwrap_or_default();
        let access = if re!(r"\bprivate\b").is_match(head) {
            JavaAccess::Private
        } else if re!(r"\bprotected\b").is_match(head) {
            JavaAccess::Protected
        } else {
            JavaAccess::Public
        };
        Some(JavaModifiers {
            is_static: true,
            access,
        })
    }
    // The one Java access rule for a member reached through `path`, the
    // packages of the classes that inherit it, innermost first (empty when
    // the member is declared by the class itself): a package-private member
    // is inherited only while every class on the way is in its package; a
    // protected or public one always is; a private one never. `importer`,
    // when set, is the package of a file that statically imports the
    // member, which then needs it accessible: public, or within its package.
    fn java_access(
        &self,
        member: &Symbol,
        modifiers: JavaModifiers,
        path: &[String],
        importer: Option<&str>,
    ) -> bool {
        let package = self.type_imports.namespace(&member.file_path, 0);
        let inherited = match modifiers.access {
            JavaAccess::Private => path.is_empty(),
            JavaAccess::Package => path.iter().all(|p| p == package),
            JavaAccess::Protected | JavaAccess::Public => true,
        };
        let accessible = match (importer, modifiers.access) {
            (None, _) | (Some(_), JavaAccess::Public) => true,
            (Some(_), JavaAccess::Private) => false,
            (Some(importer), _) => importer == package,
        };
        inherited && accessible
    }
    // Whether a Java static import can name `member`, reached through
    // `path` (see java_access): declared `static` and accessible from the
    // importing file. The direct selection and the inherited fallback both
    // ask here. A file that cannot be parsed yields no edge.
    fn java_static_importable(&self, member: &Symbol, path: &[String]) -> bool {
        let Some(modifiers) = self.java_modifiers(member) else {
            return false;
        };
        modifiers.is_static
            && self.java_access(
                member,
                modifiers,
                path,
                Some(self.type_imports.namespace(&self.source.path, 0)),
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
            // The scope chain first: locals and parameters, then members of
            // the enclosing types, their partial parts and bases. Built only
            // when a static import exists.
            if !types.is_empty() && !from.is_some_and(|f| self.csharp_scope_declares(f, name)) {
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
                        .filter(|s| {
                            self.java_member_of(s, &supers).is_some_and(|sup| {
                                self.java_modifiers(s).is_some_and(|modifiers| {
                                    self.java_access(s, modifiers, &sup.path, None)
                                })
                            })
                        })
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
            // A Java static import, explicit or `X.*`, reaches only static
            // members of its class X, not instance methods or members of
            // another type declared in the same file.
            let owned = |s: &Symbol| {
                !(bound.java_on_demand || lang == "Java")
                    || is_type(s)
                    || s.qualified_name.rsplit_once('.').is_some_and(|(owner, _)| {
                        // A Kotlin companion's `@JvmStatic` member is a static
                        // of the enclosing class: K.Companion.foo is K.foo.
                        let owner = match owner.rsplit_once('.') {
                            Some((outer, "Companion")) if s.language == "Kotlin" => outer,
                            _ => owner,
                        };
                        let owner = owner.rsplit('.').next().unwrap_or(owner);
                        bound
                            .raw
                            .iter()
                            .any(|class| class.rsplit('.').next() == Some(owner))
                    }) && self.java_static_importable(s, &[])
            };
            let mut selected: Vec<_> = candidates
                .clone()
                .filter(|s| bound.matches_call(&self.source.path, &s.file_path) && owned(s))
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
                .filter(|s| bound.matches_call(&self.source.path, &s.file_path) && owned(s));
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
                let mut supers = HashMap::new();
                for class in &bound.raw {
                    let class = class.rsplit('.').next().unwrap_or(class);
                    supers.extend(self.java_supers(class, &bound.resolved, false));
                }
                let mut inherited = candidates.clone().filter(|s| {
                    self.java_member_of(s, &supers)
                        .is_some_and(|sup| self.java_static_importable(s, &sup.path))
                });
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
                // Only a bare `f()` names N\f; `\Other\f()` names neither.
                if bare && !rooted {
                    local
                } else {
                    vec![]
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
        let mut it = candidates.filter(|s| {
            (lang != "Svelte" || s.file_path != self.source.path) && self.unbound_visible(from, s)
        });
        let Some(first) = it.next() else {
            return vec![];
        };
        let Some(second) = it.next() else {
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
            "Python" => {
                let stars = self.python_stars.get_or_init(|| self.star_imported());
                stars
                    .modules
                    .get(python_stem(&s.file_path))
                    .is_some_and(|filters| filters.iter().any(|f| f.allows(&s.name)))
                    || stars
                        .named
                        .contains(&(python_stem(&s.file_path).to_owned(), s.name.to_string()))
            }
            "JavaScript" | "TypeScript" => match s.language.as_str() {
                // A component's script is module scoped. A Vue script can
                // still declare globals inside declare global.
                "Svelte" | "Astro" => false,
                "JavaScript" | "TypeScript" | "Vue" => {
                    !self.js_shadowed(from, &s.name) && self.js_visible(from, s)
                }
                _ => true,
            },
            _ => true,
        }
    }

    /// Report whether a JavaScript or TypeScript declaration is global: it
    /// sits inside declare global, or at the top level of a classic script
    /// outside any declare module "name" block. A namespace member is seen
    /// only from inside the same namespace path or one nested in it. A file
    /// whose tree is unavailable (parse failure or timeout) is treated as a
    /// module, so it contributes no unbound edges.
    fn js_visible(&self, from: Option<&Symbol>, s: &Symbol) -> bool {
        let at = s.source_start_byte;
        let path = {
            let mut cache = self.js_scripts.borrow_mut();
            let Some(facts) = self.module_facts(&mut cache, &s.file_path) else {
                return false;
            };
            if facts.globals.iter().any(|r| r.contains(&at)) {
                return true;
            }
            if facts.module || s.language == "Vue" || facts.hidden.iter().any(|r| r.contains(&at)) {
                return false;
            }
            facts.namespace_at(at).to_owned()
        };
        if path.is_empty() {
            return true;
        }
        let mut cache = self.js_scripts.borrow_mut();
        let Some(own) = self.module_facts(&mut cache, &self.source.path) else {
            return false;
        };
        let inside = |enclosing: &str| {
            enclosing == path
                || enclosing
                    .strip_prefix(path.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
        };
        match from {
            Some(caller) => inside(own.namespace_at(caller.source_start_byte)),
            // A file-owned call, such as a namespace initializer statement,
            // has no position here. Accept it when this file opens the same
            // namespace path.
            None => own
                .namespaces
                .iter()
                .any(|(enclosing, _)| inside(enclosing)),
        }
    }

    /// Report whether every reference to `name` in the caller (a call, a
    /// constructor or a callback argument) sits where the caller's own file
    /// binds that name (a parameter, catch parameter or local). Such a use
    /// never reaches another file's function. A binding elsewhere in the
    /// caller, such as a later inner block, does not shadow a use outside it.
    fn js_shadowed(&self, from: Option<&Symbol>, name: &str) -> bool {
        let mut cache = self.js_scripts.borrow_mut();
        let Some(own) = self.module_facts(&mut cache, &self.source.path) else {
            return false;
        };
        let inside = |at: usize| {
            from.is_none_or(|caller| caller.source_start_byte <= at && at < caller.source_end_byte)
        };
        let mut sites = own
            .calls
            .iter()
            .filter(|(callee, at)| callee == name && inside(*at))
            .map(|(_, at)| *at)
            .peekable();
        sites.peek().is_some()
            && sites.all(|at| {
                own.bindings
                    .iter()
                    .any(|(bound, scope)| bound == name && scope.contains(&at))
            })
    }

    fn module_facts<'c>(
        &self,
        cache: &'c mut HashMap<String, Option<crate::syntax::js_scopes::ModuleFacts>>,
        path: &str,
    ) -> Option<&'c crate::syntax::js_scopes::ModuleFacts> {
        cache
            .entry(path.to_owned())
            .or_insert_with(|| {
                let file = self.modules.file(path)?;
                if !matches!(file.language.as_str(), "JavaScript" | "TypeScript" | "Vue") {
                    return None;
                }
                let mut failures = Vec::new();
                let facts = crate::syntax::js_scopes::Scan::module_facts(
                    file,
                    self.scope_timeout,
                    &mut failures,
                );
                let mut reported = self.scope_failures.borrow_mut();
                for d in failures {
                    reported.entry(path.to_owned()).or_insert(d);
                }
                facts
            })
            .as_ref()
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
            for (module, names) in imports.imports.iter().cloned() {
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

pub(in crate::edges) type FromImports = std::rc::Rc<crate::syntax::python_scopes::ModuleImports>;

impl Calls<'_> {
    /// A Python file's from-imports, parsed once per snapshot under the
    /// relation-phase scope budget. A parse failure is reported once and
    /// leaves the file without visible imports.
    fn from_imports(&self, path: &str, file: &File) -> Option<FromImports> {
        if let Some(cached) = self.python_imports.borrow().get(path) {
            return cached.clone();
        }
        let content = String::from_utf8_lossy(&file.content);
        let parsed = crate::syntax::python_scopes::from_imports(
            &content,
            self.scope_timeout.map(|(micros, _)| *micros),
        )
        .map(std::rc::Rc::new);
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
