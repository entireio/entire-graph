//! Extra receiver evidence for language constructs without standalone symbols.
//! Facts belong to their declaring class or method, never to the member name alone.
use super::*;

// Rust conventionally uses lowercase modules and uppercase enum names.
// Only the immediate qualifier matters in models::Shape::Circle { ... }.
fn rust_variant_prefix(prefix: &str) -> bool {
    prefix
        .trim_end()
        .strip_suffix("::")
        .and_then(|path| {
            path.trim_end()
                .rsplit(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .next()
        })
        .is_some_and(|name| name.starts_with(char::is_uppercase))
}

#[derive(Default)]
pub(in crate::edges::full_calls) struct Declarations<'a> {
    js_instances: HashSet<&'a str>,
    js_constructors: HashMap<&'a str, imports::Bindings<'a>>,
    python_globals: HashMap<String, Vec<(&'a str, String, String)>>,
    pub(super) properties: HashMap<&'a str, HashMap<String, String>>,
    constants: HashMap<&'a str, HashSet<String>>,
    pub(super) traits: HashMap<&'a str, Vec<String>>,
    late_static: HashSet<&'a str>,
    params: HashMap<&'a str, variables::Types>,
}

impl<'a> Index<'a> {
    pub(in crate::edges) fn prepare_js_constructors(
        &mut self,
        file: &'a File,
        modules: &modules::Modules<'a>,
    ) {
        // Resolve constructor names in the exporting module. Only retain
        // bindings for modules with a possible exported object instance.
        let mut found = false;
        for s in file.symbols.iter().filter(|s| {
            s.kind == "variable" && s.container_id.is_empty() && s.signature.contains("new")
        }) {
            // The declarator signature starts after the keyword. Only
            // immutable bindings retain a constructor across modules.
            let Some(prefix) = file.content.get(..s.source_start_byte) else {
                continue;
            };
            let prefix = prefix.trim_ascii_end();
            if let Some(before) = prefix.strip_suffix(b"const") {
                if !before
                    .last()
                    .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
                {
                    self.declared.js_instances.insert(&s.id);
                    found = true;
                }
            }
        }
        if found {
            let bindings =
                imports::template_bindings(file, &String::from_utf8_lossy(&file.content), modules);
            self.declared.js_constructors.insert(&file.path, bindings);
        }
    }

    pub(in crate::edges) fn prepare_python(
        &mut self,
        file: &'a File,
    ) -> Option<crate::syntax::python_scopes::Scopes> {
        let source = String::from_utf8_lossy(&file.content);
        // Only pre-scan possible singleton exporters. The scope walker
        // checks actual syntax and rejects all rebindings before emitting.
        if !re!(r"(?m)^[a-zA-Z_]\w*[ \t]*=[ \t]*[A-Z]\w*[ \t]*\(").is_match(&source) {
            return None;
        }
        Some(crate::syntax::python_scopes::Scopes::with_singletons(
            &source,
            &file.symbols,
            |name, ty, module| {
                self.declared
                    .python_globals
                    .entry(name.into())
                    .or_default()
                    .push((&file.path, ty.into(), module.into()));
            },
        ))
    }
}

impl<'a> Declarations<'a> {
    pub(in crate::edges::full_calls) fn collect(&mut self, file: &'a File) {
        if !(file.language == "PHP"
            || file.language == "Java" && file.symbols.iter().any(|s| s.kind == "enum"))
        {
            return;
        }
        let source = String::from_utf8_lossy(&file.content);
        let offsets = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect::<Vec<_>>();
        for s in &file.symbols {
            let Some(&start) = offsets.get(s.start_line.wrapping_sub(1)) else {
                continue;
            };
            let end = offsets.get(s.end_line).copied().unwrap_or(source.len());
            let Some(text) = source.get(start..end) else {
                continue;
            };
            if file.language == "Java" {
                if s.kind != "enum" {
                    continue;
                }
                let masked = resolver::masked(text);
                let Some((_, body)) = masked.split_once('{') else {
                    continue;
                };
                let mut body = body.split(';').next().unwrap();
                while let Some(name) = re!(r"^\s*([A-Za-z_$][\w$]*)").captures(body) {
                    self.constants
                        .entry(&s.id)
                        .or_default()
                        .insert(name[1].into());
                    let Some(comma) = routes::delimiter(body, ',') else {
                        break;
                    };
                    body = &body[comma + 1..];
                }
                continue;
            }
            if matches!(s.kind.as_str(), "class" | "trait") {
                self.properties.insert(&s.id, dynamic::php_properties(text));
                let masked = dynamic::php_mask(text);
                for c in re!(r"\buse\s+([\w\\,\s]+);").captures_iter(&masked) {
                    self.traits.entry(&s.id).or_default().extend(
                        c[1].split(',')
                            .map(|t| hierarchy::last_segment(t).to_owned()),
                    );
                }
            }
            if !matches!(s.kind.as_str(), "method" | "function") {
                continue;
            }
            let code = dynamic::php_mask(text);
            if re!(r"\breturn\s+new\s+static\s*[(;]").is_match(&code) {
                self.late_static.insert(&s.id);
            }
            // Only an adjacent doc comment can annotate this declaration.
            let before = source[..start].trim_end();
            let docs = before
                .strip_suffix("*/")
                .and_then(|s| s.rsplit_once("/**"))
                .map_or("", |(_, doc)| doc);
            for doc in std::iter::once(docs).chain(
                re!(r"(?s)/\*\*(.*?)\*/")
                    .captures_iter(text)
                    .map(|c| c.get(1).unwrap().as_str()),
            ) {
                for c in re!(r"@(?:param|var)\s+\??\\?(?:\w+\\)*([A-Z]\w*)(?:\|null)?\s+\$(\w+)")
                    .captures_iter(doc)
                {
                    self.params
                        .entry(&s.id)
                        .or_default()
                        .insert(c[2].into(), (c[1].into(), Source::Parameter));
                }
            }
        }
    }
}

impl<'a> Calls<'a> {
    // The declaration must be unique within the imported module. An alias
    // refers to the exported spelling, not to a same-named local.
    pub(super) fn singleton<'s>(
        &self,
        idx: &'s Index<'_>,
        receiver: &str,
    ) -> Option<(&'s str, &'s str, &'s str)> {
        let binding = self.bindings.get(receiver)?;
        if binding.js_namespace {
            return None;
        }
        if self.source.language == "Python" {
            let name = binding
                .python_aliases
                .first()
                .map_or(receiver, |(_, member)| member);
            let mut globals = idx
                .declared
                .python_globals
                .get(name)?
                .iter()
                .filter(|(path, _, _)| binding.matches(&self.source.path, path));
            return match (globals.next(), globals.next()) {
                (Some((path, ty, module)), None) => Some((ty, path, module)),
                _ => None,
            };
        }
        let name = binding.js_member.as_deref().unwrap_or(receiver);
        let mut declarations = idx.other_named.get(name)?.iter().filter(|s| {
            s.kind == "variable"
                && js(&s.language)
                && s.container_id.is_empty()
                && binding.matches_call(&self.source.path, &s.file_path)
        });
        let (Some(s), None) = (declarations.next(), declarations.next()) else {
            return None;
        };
        if !idx.declared.js_instances.contains(s.id.as_str()) {
            return None;
        }
        let ctor = re!(r"=\s*new\s+([A-Z]\w*)\s*(?:<[^>]*>)?\s*\(").captures(&s.signature)?;
        Some((ctor.get(1)?.as_str(), s.file_path.as_str(), ""))
    }

    pub(super) fn trait_method(
        &self,
        idx: &Index<'a>,
        owner: &str,
        name: &str,
    ) -> Option<&'a Symbol> {
        let mut methods = idx
            .declared
            .traits
            .get(owner)?
            .iter()
            .flat_map(|ty| self.named(ty).filter(|s| s.kind == "trait"))
            .filter_map(|t| idx.lookup(&t.id, name).map(|p| p.0));
        match (methods.next(), methods.next()) {
            (Some(m), None) => Some(m),
            _ => None,
        }
    }

    // Rust allows an associated function called new to return any type.
    // Resolve the signature on the actual impl, not every new in the file.
    fn rust_new(&self, idx: &Index<'_>, owner: &'a Symbol) -> Option<&'a Symbol> {
        let (ctor, _) = idx.lookup(&owner.id, "new")?;
        let result = ctor.signature.split_once("->")?.1.trim();
        let ty = re!(r"^(?:\w+::)*(\w+)(?:<.*>)?(?:\s+where\s+.*)?$").captures(result)?;
        if &ty[1] == "Self" {
            Some(owner)
        } else {
            self.nearest(idx, &ty[1], None)
        }
    }

    pub(super) fn declared_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        vars: &mut Variables,
        emit: &mut dyn FnMut(Relation),
    ) {
        let lang = from.language.as_str();
        let owner = if lang == "C++" && from.container_id.is_empty() {
            from.cpp
                .as_ref()
                .and_then(|m| m.definition_name.rsplit_once("::"))
                .and_then(|(path, _)| self.nearest(idx, hierarchy::last_segment(path), None))
                .map_or("", |s| s.id.as_str())
        } else {
            from.container_id.as_str()
        };
        let mut send = |container: &str, name: &str, detail: &str| {
            let Some((to, _)) = idx.lookup(container, name) else {
                return;
            };
            let to = self.definition(to);
            if to.id == from.id {
                return;
            }
            let mut r = resolved_call(
                from,
                to,
                0.81,
                "method call resolved from declared receiver type",
                scope(from, to),
                "type_inferred",
            );
            evidence(&mut r, from, "call_site", detail);
            emit(r);
        };
        if matches!(lang, "Java" | "C++" | "Rust") {
            if lang == "Rust" {
                // Process struct literals and factories together so a
                // later shadowing declaration wins in either order.
                for c in re!(
                    r"\blet\s+(?:mut\s+)?(\w+)\s*=\s*((?:\w+\s*::\s*)*)([A-Z]\w*)\s*(?:(::new)\s*\(|\{)"
                )
                .captures_iter(block)
                {
                    if c.get(4).is_none() {
                        if rust_variant_prefix(&c[2]) {
                            vars.methods.remove(&c[1]);
                            continue;
                        }
                        vars.methods
                            .insert(c[1].into(), (c[3].into(), Source::Local));
                    } else if let Some(ty) = self
                        .nearest(idx, &c[3], None)
                        .and_then(|t| self.rust_new(idx, t))
                    {
                        vars.methods
                            .insert(c[1].into(), (ty.name.clone(), Source::Factory));
                    }
                }
            } else {
                for field in idx.fields.get(owner).into_iter().flat_map(|f| f.values()) {
                    if let Some(ty) = extensions::field_type(field) {
                        vars.methods
                            .entry(field.name.clone())
                            .or_insert((ty.to_owned(), Source::Property));
                    }
                }
            }
            for c in
                re!(r"\b(\w+)\s*(?:\.|->)\s*(\w+)\s*(?:\.|->)\s*(\w+)\s*\(").captures_iter(block)
            {
                // A suffix of a longer chain is not a bare receiver.
                let prefix = block[..c.get(0).unwrap().start()].trim_end();
                if prefix.ends_with('.') || prefix.ends_with("->") {
                    continue;
                }
                let parent = if matches!(&c[1], "this" | "self") {
                    owner
                } else {
                    let ty = vars.methods.get(&c[1]).map_or(&c[1], |p| p.0.as_str());
                    let Some(parent) = self.nearest(idx, ty, None) else {
                        continue;
                    };
                    &parent.id
                };
                if idx
                    .declared
                    .constants
                    .get(parent)
                    .is_some_and(|values| values.contains(&c[2]))
                {
                    send(parent, &c[3], c[0].trim_end_matches('('));
                } else if let Some(ty) = idx
                    .fields
                    .get(parent)
                    .and_then(|m| m.get(&c[2]))
                    .and_then(|field| extensions::field_type(field))
                    .and_then(|t| self.nearest(idx, t, None))
                {
                    send(&ty.id, &c[3], c[0].trim_end_matches('('));
                }
            }
        }
        match lang {
            "Rust" | "C#" => {
                let pattern = if lang == "Rust" {
                    re!(r"\b([A-Z]\w*)\s*(?:::new\s*\([^()]*\)|\{[^{}]*\})\s*\.\s*(\w+)\s*\(")
                } else {
                    re!(r"\bnew\s+([A-Z]\w*)\s*<[^;{}()]+>\s*\([^()]*\)\s*\.\s*(\w+)\s*\(")
                };
                for c in pattern.captures_iter(block) {
                    let name = c.get(1).unwrap();
                    let literal =
                        lang == "Rust" && block[name.end()..].trim_start().starts_with('{');
                    if literal && rust_variant_prefix(&block[..name.start()]) {
                        continue;
                    }
                    let Some(ty) = self.nearest(idx, &c[1], None) else {
                        continue;
                    };
                    let ty = if lang == "Rust" && !literal {
                        let Some(ret) = self.rust_new(idx, ty) else {
                            continue;
                        };
                        ret
                    } else {
                        ty
                    };
                    send(&ty.id, &c[2], c[0].trim_end_matches('('));
                }
            }
            "Objective-C" if block.contains("self.") => {
                let Some((class, _)) = from.qualified_name.rsplit_once('.') else {
                    return;
                };
                // Objective-C interface and implementation records have
                // different IDs. Read the property on the interface and
                // dispatch to the implementation which owns the selector.
                let mut interfaces = self
                    .named(class)
                    .filter(|s| s.signature.starts_with("@interface "));
                let (Some(interface), None) = (interfaces.next(), interfaces.next()) else {
                    return;
                };
                for c in re!(r"\[\s*self\.(\w+)\s+(\w+)").captures_iter(block) {
                    let ty = re!(r"@property\s*(?:\([^)]*\))?\s*([A-Z]\w*)\s*\*\s*(\w+)\s*;")
                        .captures_iter(&interface.signature)
                        .find(|p| p[2] == c[1]);
                    if let Some(target) = ty.and_then(|p| self.nearest(idx, &p[1], Some(&c[2]))) {
                        send(&target.id, &c[2], &c[0]);
                    }
                }
            }
            "C++" if from.container_id.is_empty() && !owner.is_empty() => {
                for c in re!(r"\bthis\s*->\s*(\w+)\s*\(").captures_iter(block) {
                    send(owner, &c[1], c[0].trim_end_matches('('));
                }
            }
            "PHP" => {
                if let Some(params) = idx.declared.params.get(from.id.as_str()) {
                    for (name, ty) in params {
                        vars.methods
                            .entry(name.clone())
                            .or_insert_with(|| ty.clone());
                    }
                }
                for c in re!(r"\$(\w+)\s*=\s*new\s+static\s*[(;]").captures_iter(block) {
                    if let Some((ty, _)) = from.qualified_name.rsplit_once('.') {
                        vars.methods.insert(
                            c[1].into(),
                            (hierarchy::last_segment(ty).into(), Source::Local),
                        );
                    }
                }
                for c in
                    re!(r"\b(\w+)::(\w+)\s*\([^()]*\)\s*\??->\s*(\w+)\s*\(").captures_iter(block)
                {
                    let class = if matches!(&c[1], "static" | "self") {
                        owner
                    } else {
                        let Some(ty) = self.nearest(idx, &c[1], None) else {
                            continue;
                        };
                        &ty.id
                    };
                    if idx
                        .lookup(class, &c[2])
                        .is_some_and(|(m, _)| idx.declared.late_static.contains(m.id.as_str()))
                    {
                        send(class, &c[3], c[0].trim_end_matches('('));
                    }
                }
                for c in
                    re!(r"\bnew\s+static\s*\([^()]*\)\s*\)?\s*->\s*(\w+)\s*\(").captures_iter(block)
                {
                    send(owner, &c[1], c[0].trim_end_matches('('));
                }
            }
            "JavaScript" if block.contains("this") => {
                for c in re!(r"\bconst\s+([\w$]+)\s*=\s*this\s*(?:;|\n|$)").captures_iter(block) {
                    if let Some((ty, _)) = from.qualified_name.rsplit_once('.') {
                        vars.methods.insert(
                            c[1].into(),
                            (hierarchy::last_segment(ty).into(), Source::Local),
                        );
                    }
                }
            }
            _ => {}
        }
        if matches!(lang, "JavaScript" | "Python") && !self.bindings.is_empty() {
            // Untyped parameters and local bindings have no inferred type,
            // but still take precedence over an imported singleton.
            let mut shadowed = HashSet::new();
            if let Some(names) = from.parameter_names.as_deref().filter(|_| js(lang)) {
                shadowed.extend(names.iter().map(String::as_str));
            } else if let Some((_, rest)) = from.signature.split_once('(') {
                let args = rest.split_once(')').map_or(rest, |(args, _)| args);
                for c in re!(r"(?:^|,)\s*(?:\.\.\.|\*{1,2})?([\w$]+)").captures_iter(args) {
                    shadowed.insert(c.get(1).unwrap().as_str());
                }
            }
            if js(lang) {
                for c in re!(r"\b(?:const|let|var|class|function)\s+([\w$]+)").captures_iter(block)
                {
                    shadowed.insert(c.get(1).unwrap().as_str());
                }
            }
            for c in re!(r"\b([\w$]+)\s*\.\s*([\w$]+)\s*\(").captures_iter(block) {
                if vars.methods.contains_key(&c[1]) || shadowed.contains(&c[1]) {
                    continue;
                }
                if lang == "Python"
                    && !self
                        .py
                        .as_ref()
                        .is_some_and(|py| py.imported_receiver(&from.id, &c[1], &c[2]))
                {
                    continue;
                }
                let Some((ty, path, module)) = self.singleton(idx, &c[1]) else {
                    continue;
                };
                if lang == "JavaScript" {
                    let Some(bindings) = idx.declared.js_constructors.get(path) else {
                        continue;
                    };
                    let imported = bindings.get(ty);
                    let name = imported.and_then(|b| b.js_member.as_deref()).unwrap_or(ty);
                    let mut targets = self.named(name).filter(|s| {
                        is_type(s)
                            && !s.local
                            && imported.map_or(s.file_path == path, |b| {
                                !b.js_namespace && b.matches_call(path, &s.file_path)
                            })
                    });
                    if let (Some(target), None) = (targets.next(), targets.next()) {
                        send(&target.id, &c[2], c[0].trim_end_matches('('));
                    }
                    continue;
                }
                // A Python instance can have a shadowed or unbound constructor.
                if ty.is_empty() {
                    continue;
                }
                if !module.is_empty() {
                    let imported = imports::Binding::python(module, ty);
                    let mut targets = self.named(ty).filter(|s| {
                        s.language == "Python"
                            && is_type(s)
                            && !s.local
                            && s.container_id.is_empty()
                            && imported.matches(path, &s.file_path)
                    });
                    if let (Some(target), None) = (targets.next(), targets.next()) {
                        send(&target.id, &c[2], c[0].trim_end_matches('('));
                    }
                    continue;
                }
                let mut local = self.named(ty).filter(|s| {
                    s.file_path == path && is_type(s) && !s.local && s.container_id.is_empty()
                });
                if let (Some(t), None) = (local.next(), local.next()) {
                    send(&t.id, &c[2], c[0].trim_end_matches('('))
                }
            }
        }
    }
}
