use super::*;
// The binding of a Java file's `import static X.*;` classes. No identifier
// spells this key, so it is read only for a call no other binding names.
pub(in crate::edges) const JAVA_STATIC_ON_DEMAND: &str = "import static *";
/// Each Kotlin import directive as its path, star imports keeping their
/// `.*`, and its `as` alias.
pub(in crate::edges) fn kotlin_imports(
    content: &str,
) -> impl Iterator<Item = (&str, Option<&str>)> {
    re!(r"(?m)^\s*import\s+([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*(?:\.\*)?)(?:\s+as\s+([A-Za-z_][A-Za-z0-9_]*))?")
        .captures_iter(content)
        .filter_map(|c| Some((c.get(1)?.as_str(), c.get(2).map(|a| a.as_str()))))
}

impl Binder<'_, '_> {
    pub(super) fn kotlin(&mut self, content: &str, found: &mut ImportSpecs) {
        let specs = &mut found.names;
        let lines = import_lines(content);
        // IMPORTS is file-oriented. A Kotlin function can instead be
        // declared at package scope in a differently named .kt file,
        // so retain the authored name for the call resolver as well.
        let spec = re!(r"^\s*import\s+(?:static\s+)?([A-Za-z0-9_.*]+)");
        for line in lines {
            if let Some(c) = spec.captures(line) {
                specs.insert(c[1].to_owned());
            }
        }
        for (module, alias) in kotlin_imports(content) {
            if module.ends_with(".*") {
                continue;
            }
            self.bind(
                alias.unwrap_or_else(|| module.rsplit('.').next().unwrap_or_default()),
                module,
            );
        }
    }

    pub(super) fn java(&mut self, content: &str) {
        let f = self.f;
        let modules = self.modules;
        // A static import names the class that declares the member.
        // The binding resolves through that class, so an external
        // import never falls back to a same-named workspace method.
        // A class this repository's package may declare in another
        // file is not external: leave its call to the workspace match.
        // `import static X.*;` binds every other name through X the
        // same way, unless a class may be declared in another file.
        let mut wildcard = Binding {
            policy: self.policy,
            java_on_demand: true,
            ..Default::default()
        };
        let mut known = true;
        for import in java_header::java_class_header(content).static_imports {
            let class = import.class.as_str();
            let package = class.rsplit_once('.').map_or("", |p| p.0);
            let resolved = modules.resolve(&f.path, class);
            match import.member {
                Some(member) => {
                    if resolved.is_some() || !modules.jvm_package(package) {
                        self.bind(&member, class);
                    }
                }
                None => {
                    match resolved {
                        Some((i, ..)) => modules.follow(i, class, 0, &mut wildcard.resolved),
                        None if !modules.jvm_package(package) => {}
                        None => known = false,
                    }
                    wildcard.raw.push(class.to_owned());
                }
            }
        }
        if known && !wildcard.raw.is_empty() {
            self.bindings
                .insert(JAVA_STATIC_ON_DEMAND.to_owned(), wildcard);
        }
    }
}

pub(super) fn groovy() -> &'static crate::next::pattern::Regex {
    re!(r"^\s*import\s+([A-Za-z0-9_.]+)")
}
