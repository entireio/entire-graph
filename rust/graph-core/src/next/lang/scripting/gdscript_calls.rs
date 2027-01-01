//! GDScript class visibility, receiver lookup and signal connections.
use super::*;
#[derive(Default)]
pub(super) struct Catalog<'a> {
    // A class, by file and qualified name, to its parent as written.
    parents: HashMap<(&'a str, &'a str), String>,
    // Files that declare `class_name`, whose classes have global names.
    named: HashSet<&'a str>,
    // Declared signals by name.
    signals: HashMap<&'a str, Vec<&'a Symbol>>,
    // Autoload singletons by project file, then by name.
    projects: HashMap<&'a str, HashMap<String, String>>,
    // Class members by file and qualified name, which hide global names.
    members: HashSet<(&'a str, String)>,
    // Members that preload a script, by file and qualified name, to its
    // path and whether the member is a `var` rather than a `const`.
    aliases: HashMap<(&'a str, String), (String, bool)>,
}
impl<'a> Catalog<'a> {
    pub(super) fn register(&mut self, file: &'a File, parsed: &Scan) {
        let path = file.path.as_str();
        for r in parsed.references.iter().filter(|r| r.parent) {
            if let Some(class) = file.symbols.get(r.caller) {
                self.parents
                    .insert((path, class.qualified_name.as_str()), r.name.clone());
            }
        }
        if parsed.class_name {
            self.named.insert(path);
        }
        for member in &parsed.members {
            self.members.insert((path, member.clone()));
        }
        for (member, script) in &parsed.aliases {
            let var = parsed.alias_vars.contains(member);
            self.aliases
                .insert((path, member.clone()), (script.clone(), var));
        }
        for s in file.symbols.iter().filter(|s| s.kind == "signal") {
            self.signals.entry(s.name.as_str()).or_default().push(s);
        }
    }
    pub(super) fn finish<'m>(
        mut self,
        inv: &'a Inventory,
        files: &'m Files<'a>,
        index: &'m Index<'a>,
    ) -> ScriptClasses<'a, 'm> {
        self.projects = inv
            .manifests
            .iter()
            .filter(|(path, _)| path.rsplit('/').next() == Some("project.godot"))
            .map(|(path, data)| {
                (
                    path.as_str(),
                    game::autoloads(&String::from_utf8_lossy(data)),
                )
            })
            .collect();

        ScriptClasses {
            files,
            index,
            catalog: self,
        }
    }
}

pub(super) fn parent_matches(
    base: &str,
    container: &str,
    s: &Symbol,
    scope: &Scope<'_, '_>,
) -> bool {
    base.ends_with(".gd")
        && (scope.local)(base).is_some_and(|f| {
            f.path == s.file_path
                && f.symbols
                    .first()
                    .is_some_and(|class| class.qualified_name == container)
        })
}

// GDScript classes across the inventory, for receivers of known class.
pub(super) struct ScriptClasses<'a, 'm> {
    files: &'m Files<'a>,
    index: &'m Index<'a>,
    catalog: Catalog<'a>,
}
// What the leading name of a class name binds to where it is written.
enum Lead<'p> {
    // Nothing in scope: a global or inner class.
    Free,
    // A member, of the calling class, one enclosing it or one it inherits,
    // that preloads the script at this path, written in this file.
    Script(&'p str, &'p str),
    // Any other member, which may hold any value.
    Hidden,
}

impl<'a> ScriptClasses<'a, '_> {
    // The class of a receiver built as `name`, named through the script
    // its binding or the calling class's alias names.
    fn built(
        &self,
        name: &str,
        binding: Option<usize>,
        scan: &Scan,
        from: &str,
        scope: &str,
    ) -> Option<&'a Symbol> {
        let path = binding
            .and_then(|idx| scan.imports.get(idx))
            .map(|i| &i.0)
            .or_else(|| scan.aliases.get(&format!("{scope}.{name}")));
        self.class(path.map_or(name, String::as_str), from, scope)
    }

    // The class a name denotes in a file, seen from the class `scope`: a
    // script path names that script's class; otherwise a member that its
    // leading name finds decides (see `lead`), and else an inner class of
    // `scope` or of a class enclosing it, then a class whose script declares
    // `class_name`. A name must denote exactly one class.
    fn class(&self, name: &str, from: &str, scope: &str) -> Option<&'a Symbol> {
        if name.ends_with(".gd") {
            let f = self.files.get(import_path(from, name)?.as_str())?;
            return f
                .symbols
                .first()
                .filter(|s| f.language == "GDScript" && !f.skip && s.kind == "class");
        }
        match self.lead(name, from, scope) {
            Lead::Free => self.declared(name, from, scope),
            // An alias names its script's class; an inner class read
            // through it is not decided.
            Lead::Script(path, file) if !name.contains('.') => self.class(path, file, ""),
            Lead::Script(..) | Lead::Hidden => None,
        }
    }

    // The class a name that no member hides denotes: an inner class of
    // `scope` or of a class enclosing it, then a class whose script declares
    // `class_name`.
    fn declared(&self, name: &str, from: &str, scope: &str) -> Option<&'a Symbol> {
        let short = name.rsplit('.').next().unwrap_or(name);
        let options = self.index.get(&("GDScript", short.to_owned()))?;
        let unique = |found: &mut dyn Iterator<Item = &&'a Symbol>| {
            let class = found.next()?;
            found.next().is_none().then_some(*class)
        };
        let mut outer = Some(scope).filter(|s| !s.is_empty());
        while let Some(prefix) = outer {
            let qualified = format!("{prefix}.{name}");
            let mut inner = options.iter().filter(|s| {
                s.kind == "class" && s.file_path == from && s.qualified_name == qualified
            });
            if let Some(class) = unique(&mut inner) {
                return Some(class);
            }
            outer = prefix.rsplit_once('.').map(|p| p.0);
        }
        unique(&mut options.iter().filter(|s| {
            s.kind == "class"
                && s.qualified_name == name
                && self.catalog.named.contains(s.file_path.as_str())
        }))
    }

    // The one reader of the leading name `A` of `A(.B)*` among members: the
    // first member named `A` of the class `scope` or a class it inherits
    // from, then of each class enclosing it and its parents, nearest first. A member that
    // preloads a script names that script; any other hides every global
    // name `A` starts, as a function's variable does where the line is read.
    // A `var` that preloads a script names it only in its own class, whose
    // writes the scan has read; in any other class it hides the name.
    // Parents are named without this check, so the walk never recurses.
    fn lead(&self, name: &str, from: &'a str, scope: &str) -> Lead<'_> {
        let lead = name.split('.').next().unwrap_or_default();
        let at = |file: &'a str, class: &str| {
            let key = (file, format!("{class}.{lead}"));
            match self.catalog.aliases.get(&key) {
                Some((path, var)) if !*var || (file == from && class == scope) => {
                    Some(Lead::Script(path.as_str(), file))
                }
                Some(_) => Some(Lead::Hidden),
                None => self.catalog.members.contains(&key).then_some(Lead::Hidden),
            }
        };
        // A class's own and inherited members come before those of the
        // classes enclosing it.
        let mut outer = Some(scope).filter(|s| !s.is_empty());
        while let Some(prefix) = outer {
            if let Some(found) = at(from, prefix) {
                return found;
            }
            let mut class = self.files.get(from).and_then(|f| {
                f.symbols
                    .iter()
                    .find(|s| s.kind == "class" && s.qualified_name == prefix)
            });
            let mut seen = HashSet::new();
            while let Some(c) = class.filter(|c| seen.insert(c.id.as_str())) {
                let path = c.file_path.as_str();
                let outer = c.qualified_name.rsplit_once('.').map_or("", |p| p.0);
                class = self
                    .catalog
                    .parents
                    .get(&(path, c.qualified_name.as_str()))
                    .and_then(|parent| match parent.ends_with(".gd") {
                        true => self.class(parent, path, outer),
                        false => self.declared(parent, path, outer),
                    });
                if let Some(found) = class.and_then(|p| at(p.file_path.as_str(), &p.qualified_name))
                {
                    return found;
                }
            }
            outer = prefix.rsplit_once('.').map(|p| p.0);
        }
        Lead::Free
    }

    // A method of a class, inherited from the nearest parent that declares
    // it. A missing parent, a cycle or a tie gives no target.
    fn method(&self, class: &'a Symbol, name: &str) -> Option<&'a Symbol> {
        let options = self.index.get(&("GDScript", name.to_owned()))?;
        self.member(class, options, "function")
    }

    // A signal of a class or of its nearest parent that declares it.
    fn signal(&self, class: &'a Symbol, name: &str) -> Option<&'a Symbol> {
        self.member(class, self.catalog.signals.get(name)?, "signal")
    }

    fn member(
        &self,
        mut class: &'a Symbol,
        options: &[&'a Symbol],
        kind: &str,
    ) -> Option<&'a Symbol> {
        let mut seen = HashSet::new();
        while seen.insert(class.id.as_str()) {
            let mut methods = options.iter().filter(|s| {
                s.kind == kind
                    && s.file_path == class.file_path
                    && s.qualified_name.rsplit_once('.').map_or("", |p| p.0) == class.qualified_name
            });
            if let Some(method) = methods.next() {
                return methods.next().is_none().then_some(*method);
            }
            let parent = self
                .catalog
                .parents
                .get(&(class.file_path.as_str(), class.qualified_name.as_str()))?;
            let scope = class.qualified_name.rsplit_once('.').map_or("", |p| p.0);
            class = self.class(parent, &class.file_path, scope)?;
        }
        None
    }

    // The script class of an autoload singleton named in the nearest
    // `project.godot` above the file. Only an enabled singleton (`*`) has a
    // global name; a scene, a missing script or a path that leaves the
    // project gives none. A class that GDScript code could name the same
    // way, a member the calling class declares or inherits from a parent
    // script, or an alias hides the singleton.
    fn autoload(&self, name: &str, from: &str, scope: &str) -> Option<&'a Symbol> {
        if self.catalog.projects.is_empty()
            || name.is_empty()
            || name.contains('.')
            || matches!(name, "self" | "super")
        {
            return None;
        }
        // A member or alias of the calling class, one enclosing it or one it
        // inherits hides the name.
        if !matches!(self.lead(name, from, scope), Lead::Free) {
            return None;
        }
        let classes = self.index.get(&("GDScript", name.to_owned()));
        if classes.is_some_and(|options| {
            options.iter().any(|s| {
                s.kind == "class"
                    && (s.qualified_name == name
                        && self.catalog.named.contains(s.file_path.as_str())
                        || s.file_path == from && s.qualified_name.ends_with(&format!(".{name}")))
            })
        }) {
            return None;
        }
        let mut dir = from.rsplit_once('/').map_or("", |p| p.0);
        let project = loop {
            let project = if dir.is_empty() {
                "project.godot".to_owned()
            } else {
                format!("{dir}/project.godot")
            };
            if self.catalog.projects.contains_key(project.as_str()) {
                break project;
            }
            if dir.is_empty() {
                return None;
            }
            dir = dir.rsplit_once('/').map_or("", |p| p.0);
        };
        let path = self.catalog.projects[project.as_str()]
            .get(name)?
            .strip_prefix('*')?
            .strip_prefix("res://")?;
        if !path.ends_with(".gd") || path.split('/').any(|p| p == "..") {
            return None;
        }
        let f = self.files.get(import_path(&project, path)?.as_str())?;
        f.symbols
            .first()
            .filter(|s| f.language == "GDScript" && !f.skip && s.kind == "class")
    }

    pub(super) fn target(
        &self,
        scope: &Scope<'a, '_>,
        scan: &Scan,
        r: &Reference,
        caller_owner: &str,
        owner: &str,
        name: &str,
    ) -> Option<&'a Symbol> {
        let lang = "GDScript";
        let file = scope.file;
        let index = self.index;
        let class = r.class.as_deref();
        let parent = self
            .catalog
            .parents
            .get(&(file.path.as_str(), caller_owner))
            .map(String::as_str);
        let alias = if !owner.is_empty() {
            r.binding
                .map(|idx| &scan.imports[idx].0)
                .or_else(|| scan.aliases.get(&format!("{caller_owner}.{owner}")))
        } else {
            None
        };
        if class.is_none() && owner == "super" {
            // `super.name()` starts the lookup at the caller's parent,
            // which is named from the scope enclosing the caller's class.
            let outer = caller_owner.rsplit_once('.').map_or("", |p| p.0);
            parent
                .and_then(|base| self.class(base, &file.path, outer))
                .and_then(|class| self.method(class, name))
        } else if class.is_some() {
            // A typed receiver names a class, never an unnamed script's
            // stem, and binds only to that class or its parents.
            self.built(owner, r.binding, scan, &file.path, caller_owner)
                .and_then(|class| self.method(class, name))
        } else if r.foreign {
            // A node path or a field of another value names no
            // declaration by the receiver's name.
            None
        } else if let Some(lead) = (alias.is_none() && !owner.is_empty())
            .then(|| self.lead(owner, &file.path, caller_owner))
            .filter(|lead| !matches!(lead, Lead::Free))
        {
            // A member of the receiver's name decides: an alias, in an
            // enclosing or parent class, names its script; any other
            // member hides the class its name denotes, and binds by its
            // name only where the name denotes no class.
            match lead {
                Lead::Script(..) => self
                    .class(owner, &file.path, caller_owner)
                    .and_then(|class| self.method(class, name)),
                _ if self.declared(owner, &file.path, caller_owner).is_some() => None,
                _ => index.get(&(lang, key(lang, name))).and_then(|options| {
                    scope.select(options, r, caller_owner, owner, alias, parent)
                }),
            }
        } else {
            index
                .get(&(lang, key(lang, name)))
                .and_then(|options| scope.select(options, r, caller_owner, owner, alias, parent))
                .or_else(|| {
                    // A class that does not declare the method inherits it.
                    if r.parent || r.foreign || matches!(owner, "" | "self") {
                        return None;
                    }
                    self.class(
                        alias.map_or(owner, String::as_str),
                        &file.path,
                        caller_owner,
                    )
                    .or_else(|| {
                        // An autoload singleton calls its script's method.
                        if alias.is_some() {
                            return None;
                        }
                        self.autoload(owner, &file.path, caller_owner)
                    })
                    .and_then(|class| self.method(class, name))
                })
        }
    }

    pub(super) fn connections(&self, file: &'a File, scan: &Scan, emit: &mut dyn FnMut(Relation)) {
        // A connected handler listens on the signal: the signal of the
        // caller's own class, of a typed receiver's class or of an autoload
        // singleton, and a method of the caller's own class.
        for c in &scan.connections {
            let Some(from) = file.symbols.get(c.caller) else {
                continue;
            };
            let caller_owner = from.qualified_name.rsplit_once('.').map_or("", |p| p.0);
            let own = file
                .symbols
                .iter()
                .find(|s| s.kind == "class" && s.qualified_name == caller_owner);
            let emitter = if let Some(class) = &c.class {
                self.built(class, c.binding, scan, &file.path, caller_owner)
            } else if let Some(receiver) = &c.receiver {
                self.autoload(receiver, &file.path, caller_owner)
            } else {
                own
            };
            let Some(signal) = emitter.and_then(|class| self.signal(class, &c.signal)) else {
                continue;
            };
            let Some(handler) = own.and_then(|class| self.method(class, &c.handler)) else {
                continue;
            };
            let (relation_scope, resolution, confidence) = if handler.file_path == signal.file_path
            {
                ("file", "exact", 0.95)
            } else {
                ("workspace", "name_only", 0.7)
            };
            emit(Relation {
                record_type: "relation",
                from_id: handler.id.clone(),
                to_id: signal.id.clone(),
                kind: "LISTENS_ON".into(),
                confidence,
                reason: "GDScript signal connected to a method".into(),
                relation_scope: relation_scope.into(),
                resolution: resolution.into(),
                target_kind: "symbol".into(),
                provenance: "EXTRACTED".into(),
                evidence: vec![Evidence::new(
                    "signal_connection",
                    &file.path,
                    c.line,
                    c.end,
                    &c.text,
                )],
                ..Default::default()
            });
        }
    }
}
