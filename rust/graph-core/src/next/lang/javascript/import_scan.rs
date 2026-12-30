use super::*;
use crate::next::gpu::extract::{script_has, COMPONENT, IMPORT, OPTIONS};
// Calls and JSX tags follow the same bounded named re-export chain.
pub(in crate::edges) fn follow_js_member<'a>(
    modules: &modules::Modules<'a>,
    mut target: usize,
    local: &str,
    member: &mut Option<String>,
    resolved: &mut HashSet<&'a str>,
    forwarders: &mut Vec<&'a str>,
) -> (usize, Option<String>) {
    for _ in 0..8 {
        let current = member.as_deref().unwrap_or(local);
        let Some((next, original)) = modules.named_export(target, current) else {
            if let Some(origin) = modules.local_export(target, current) {
                let exported = member
                    .replace(origin.to_owned())
                    .unwrap_or_else(|| local.to_owned());
                return (target, Some(exported));
            }
            break;
        };
        forwarders.push(modules.path(target));
        *member = Some(original.to_owned());
        if next == target || resolved.contains(modules.path(next)) {
            break;
        }
        resolved.insert(modules.path(target));
        target = next;
        if original == "*" {
            break;
        }
    }
    (target, None)
}

impl Binder<'_, '_> {
    // Mode only affects package maps. Keep a single IMPORTS entry (and
    // its eager/deferred status) when both loaders reach the same file.

    fn alternate(&self, spec: &str, mode: Mode) -> bool {
        let default_mode = self.default_mode;
        let f = self.f;
        let modules = self.modules;
        mode != default_mode
            && !spec.starts_with('.')
            && modules.resolve_in(&f.path, spec, mode).map(|r| r.0)
                != modules.resolve_in(&f.path, spec, default_mode).map(|r| r.0)
    }

    pub(super) fn static_imports(&mut self, content: &str, imports_found: &mut ImportSpecs) {
        let f = self.f;
        let modules = self.modules;
        let specs = &mut imports_found.names;
        let import_lines = &mut imports_found.lines;
        if let Some(sources) = modules.reexports.get(f.path.as_str()) {
            specs.extend(sources.iter().cloned());
        }
        let component = matches!(f.language.as_str(), "Svelte" | "Astro");
        if let Some(sites) = &f.import_sites {
            for (&at, span) in &sites.declarations {
                if let Some(module) = content.get(span.clone()).filter(|s| !s.trim().is_empty()) {
                    if f.language == "TypeScript"
                        && sites.ts_loaders.contains_key(&at)
                        && self.alternate(module, Mode::Require)
                    {
                        imports_found
                            .alternate
                            .insert(module.to_owned(), (Mode::Require, None));
                    } else {
                        specs.insert(module.to_owned());
                    }
                }
            }
        }
        if !script_has(f, content, IMPORT) {
            return;
        }
        let mut line = 1;
        let mut offset = 0;
        // A type modifier must precede a binding. In "import type from"
        // the identifier itself is the default binding.
        let imports = re!(r#"(?mx)
            (?:^|;)\s*(?P<keyword>import)\s+
            (?:
                (?:type\s+)?
                (?:
                    (?P<default>[A-Za-z_$][\w$]*)\s+
                  |
                    (?:(?P<mixed>[A-Za-z_$][\w$]*)\s*,\s*)?
                    (?:\{(?P<named>[^}]*)\}|\*\s+as\s+(?P<namespace>[A-Za-z_$][\w$]*))\s*
                )
                from\s*
            )?
            ['"](?P<module>[^'"]+)['"]
        "#);
        for c in imports.captures_iter(content) {
            let Some(keyword) = c.name("keyword") else {
                continue;
            };
            let start = keyword.start();
            if f.import_sites
                .as_ref()
                .is_some_and(|sites| !sites.declarations.contains_key(&start))
            {
                continue;
            }
            let Some(module) = c.name("module").map(|m| m.as_str()) else {
                continue;
            };
            let default = c.name("default").or_else(|| c.name("mixed"));
            let named = c.name("named");
            let namespace = c.name("namespace");
            if component {
                line += content[offset..start]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                offset = start;
                import_lines.entry(module.to_owned()).or_insert(line);
            }
            specs.insert(module.to_owned());
            if let Some(default) = default {
                self.bind_member(default.as_str(), module, Some("default"), false, false);
            }
            if let Some(namespace) = namespace {
                self.bind_member(namespace.as_str(), module, None, true, true);
            }
            for item in named
                .into_iter()
                .flat_map(|items| items.as_str().split(','))
            {
                let (member, local) = names(item);
                self.bind_member(
                    local,
                    module,
                    (local != member).then_some(member),
                    member != "default",
                    false,
                );
            }
        }
    }

    pub(super) fn loaders(
        &mut self,
        content: &str,
        imports_found: &mut ImportSpecs,
        include_options: bool,
    ) {
        let f = self.f;
        let modules = self.modules;
        let default_mode = self.default_mode;
        // Bind static async loaders for template consumers. Router
        // component factories outside the components option are imports only.
        if script_has(f, content, COMPONENT) {
            for c in re!(r#"\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*defineAsyncComponent\s*\(\s*\(\s*\)\s*=>\s*import\s*\((?:\s*(?:/\*(?s:.*?)\*/|//[^\n]*\n))*\s*['"]([^'"]+)['"]\s*\)"#).captures_iter(content) {
                self.bind(&c[1], &c[2]);
            }
        }
        if include_options && script_has(f, content, OPTIONS) {
            for option in re!(r"\bcomponents\s*:\s*\{([^{}]*)\}").captures_iter(content) {
                for c in re!(r#"\b([A-Za-z_$][\w$]*)\s*:\s*\(\s*\)\s*=>\s*import\s*\((?:\s*(?:/\*(?s:.*?)\*/|//[^\n]*\n))*\s*['"]([^'"]+)['"]\s*\)"#).captures_iter(&option[1]) {
                        self.bind(&c[1], &c[2]);
                    }
            }
        }
        // An immediate property selects a named export. Chained calls
        // or accesses no longer bind the exported value itself.
        fn loader_member<'s>(
            item: &'s str,
            module_tail: Option<&'s str>,
            require: bool,
            namespaces: &mut Vec<(&'s str, bool)>,
        ) -> (&'s str, Option<&'s str>, bool) {
            let (member, local) = names(item);
            if let Some(tail) = module_tail {
                if let Some(selected) = re!(r"^\s*\.\s*([A-Za-z_$][\w$]*)[ \t]*(?:[;,\r\n]|$)")
                    .captures(tail)
                    .and_then(|c| c.get(1))
                {
                    return (
                        local,
                        Some(selected.as_str()),
                        selected.as_str() != "default",
                    );
                }
                namespaces.push((local, require));
                return (local, None, !require);
            }
            (
                local,
                (local != member).then_some(member),
                member != "default",
            )
        }
        let mut namespaces = Vec::new();
        if f.language == "TypeScript" {
            if let Some(sites) = &f.import_sites {
                for (&at, parsed) in &sites.ts_loaders {
                    let mode = if parsed.require {
                        Mode::Require
                    } else {
                        Mode::Import
                    };
                    let value = if let Some(loader) = sites.loaders.get(&at) {
                        let value = loader.target.as_str();
                        if !self.alternate(value, mode) {
                            imports_found.record(f, value, at);
                        } else if let Some(site) = sites.locations.get(&at) {
                            imports_found.record_alternate(value, mode, *site);
                        }
                        if loader.computed && !modules.full() {
                            continue;
                        }
                        value
                    } else if let Some(source) = sites
                        .declarations
                        .get(&at)
                        .and_then(|s| content.get(s.clone()))
                    {
                        // An import-equals declaration was recorded with the other static imports.
                        source
                    } else {
                        continue;
                    };
                    for binding in &parsed.bindings {
                        let Some(local) = content.get(binding.local.clone()) else {
                            continue;
                        };
                        let member = binding.member.as_ref().and_then(|m| content.get(m.clone()));
                        let named = member.is_some_and(|m| m != "default");
                        // The receiver and bare-call passes select locals by
                        // declaration. Only module bindings belong to the file.
                        let namespace = member.is_none() && !parsed.require;
                        if let Some(pos) = binding.declaration {
                            self.bind_at(local, value, member, named, namespace, Some(pos), mode);
                            if member.is_none()
                                || sites.locations.get(&at).is_some_and(Option::is_some)
                            {
                                continue;
                            }
                        } else if member.is_none() {
                            namespaces.push((local, parsed.require));
                        }
                        self.bind_at(local, value, member, named, namespace, None, mode);
                    }
                }
            }
        } else {
            // Bind computed loaders at their parsed call boundaries. A
            // comment between the callee and its argument is immaterial.
            let destructured: HashMap<_, _> =
                re!(r"\b(?:const|let|var)\s+\{([^{}]+)\}\s*=\s*await\s+(import)\s*\(")
                    .captures_iter(content)
                    .filter_map(|c| Some((c.get(2)?.start(), c.get(1)?)))
                    .collect();
            let mut pending = Vec::new();
            for (&at, loader) in f.import_sites.iter().flat_map(|sites| &sites.loaders) {
                let value = loader.target.as_str();
                imports_found.record(f, value, at);
                if let Some(items) = destructured.get(&at) {
                    for item in items.as_str().split(',') {
                        let (member, local) = names(item);
                        pending.push((local, value.to_owned(), member, items.start() - 1));
                    }
                    continue;
                }
                if modules.full() && loader.computed {
                    let Some(prefix) = content.get(..at) else {
                        continue;
                    };
                    let line = prefix.rsplit([';', '\n']).next().unwrap_or_default();
                    if let Some(c) = re!(r"\b(?:const|let|var)\s+(?:\{([^}]+)\}|([A-Za-z_$][\w$]*))\s*=\s*(?:await\s+)?$").captures(line) {
                            let Some(names) = c.get(1).or_else(|| c.get(2)) else { continue };
                            let require = content[at..].starts_with("require");
                            for item in names.as_str().split(',') {
                                let tail = c.get(2).and_then(|_| content.get(loader.end..));
                                let (local, selected, named) = loader_member(item, tail, require, &mut namespaces);
                                self.bind_member(local, value, selected, named, tail.is_some() && selected.is_none() && !require);
                            }
                        }
                }
            }
            for re in [
                re!(
                    r#"\b(?:const|let|var)\s+\{(?P<members>[^}]+)\}\s*=\s*require\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                ),
                re!(
                    r#"\b(?:const|let|var)\s+(?P<namespace>[A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:await\s+)?import\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                ),
                re!(
                    r#"\b(?:const|let|var)\s+(?P<require>[A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:await\s+)?require\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                ),
            ] {
                for c in re.captures_iter(content) {
                    let (Some(full), Some(bindings)) = (c.get(0), c.get(1)) else {
                        continue;
                    };
                    let require = c.name("require").is_some();
                    let tail =
                        (require || c.name("namespace").is_some()).then(|| &content[full.end()..]);
                    // The lexical scope walk reports a destructured name as a
                    // local declaration at its pattern. Bind it there as well.
                    let pattern = c.name("members").map(|m| m.start() - 1);
                    for item in bindings.as_str().split(',') {
                        let (local, selected, named) =
                            loader_member(item, tail, require, &mut namespaces);
                        let module = !require && tail.is_some() && selected.is_none();
                        self.bind_member(local, &c[2], selected, named, module);
                        if let Some(pos) = pattern {
                            pending.push((local, c[2].to_owned(), selected.unwrap_or(local), pos));
                        }
                    }
                }
            }
            for (local, spec, member, pos) in pending {
                self.bind_at(
                    local,
                    &spec,
                    Some(member),
                    member != "default",
                    false,
                    Some(pos),
                    default_mode,
                );
            }
        }
        for (local, require) in namespaces {
            if let Some(binding) = self.bindings.get_mut(local) {
                binding.js_namespace |= !require;
                binding.js_whole_require |= require;
            }
        }
    }
}

impl<'a> Binding<'a> {
    pub(super) fn forwarded_target(
        &mut self,
        modules: &modules::Modules<'a>,
        i: usize,
        local: &str,
    ) -> usize {
        let (target, key) = follow_js_member(
            modules,
            i,
            local,
            &mut self.member,
            &mut self.resolved,
            &mut self.js_forwarders,
        );
        self.js_export_key = key;
        target
    }

    pub(super) fn record_client(&mut self, modules: &modules::Modules<'a>, local: &str) {
        if routes::js::http_verb(local) {
            let member = self.member.as_deref().unwrap_or(local);
            self.js_client = self.resolved.iter().any(|path| {
                !self.js_forwarders.contains(path)
                    && modules
                        .js_source(path)
                        .is_some_and(|source| routes::js::client_wrapper(member, source))
            });
        }
    }
}

pub(super) fn blocked(f: &File, modules: &modules::Modules<'_>, spec: &str) -> bool {
    js_import_extension(f.import_suffix())
        && !spec.starts_with('.')
        && (modules
            .js_maps
            .ts_targets(&f.path, spec)
            .is_some_and(|(pattern, _, _)| pattern != "*")
            || (f.language == "TypeScript" && modules.has_export_map(spec)))
}
