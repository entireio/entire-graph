use super::*;

#[derive(Default)]
struct Exports<'a> {
    named: HashMap<String, (&'a str, String)>,
    stars: Vec<&'a str>,
    check_variables: bool,
}

// Preserve the binding name at each hop, including export { x as y } from './mod'.
fn named_exports<'a>(path: &'a str, modules: &modules::Modules<'a>) -> Exports<'a> {
    let mut out = Exports::default();
    let Some(file) = modules.file(path) else {
        return out;
    };
    let src = source(file);
    let code = resolver::masked(src);
    let declaration = re!(
        r"\bexport\s+(?:(?:async\s+)?function(?:\s*\*\s*|\s+)|(?:(?:abstract\s+)?class|const|let|var)\s+)([A-Za-z_$][\w$]*)"
    );
    for c in declaration.captures_iter(&code) {
        out.named.insert(c[1].to_owned(), (path, c[1].to_owned()));
    }
    out.check_variables =
        code.contains(',') && re!(r"\bexport\s+(?:const|let|var)\b").is_match(&code);
    let clauses = re!(r"\bexport\s*(?:\{([^}]*)\}|(\*))\s*(from\b)?");
    for c in clauses.captures_iter(&code) {
        let target = if let Some(from) = c.get(3) {
            let Some(module) = re!(r#"^\s*['"]([^'"]+)['"]"#).captures(&src[from.end()..]) else {
                continue;
            };
            modules
                .resolve(path, &module[1])
                .map(|(i, ..)| modules.path(i))
                .unwrap_or("")
        } else {
            path
        };
        if c.get(2).is_some() {
            if !target.is_empty() && target != path {
                out.stars.push(target);
            }
            continue;
        }
        for item in c[1].split(',') {
            let mut words = item.split_whitespace();
            let (local, public) = match (words.next(), words.next(), words.next(), words.next()) {
                (Some(local), None, None, None) => (local, local),
                (Some(local), Some("as"), Some(public), None) => (local, public),
                _ => continue,
            };
            out.named
                .insert(public.to_owned(), (target, local.to_owned()));
        }
    }
    out
}

// Explicit bindings shadow star exports even when the declaration is
// non-callable. Keep distinct star endpoints to detect ambiguous calls.
fn spec_targets<'a>(
    path: &'a str,
    name: &str,
    modules: &modules::Modules<'a>,
    exports: &mut HashMap<&'a str, Exports<'a>>,
) -> Vec<(&'a str, String)> {
    let mut pending = vec![(path, name.to_owned(), 0)];
    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    while let Some((path, name, depth)) = pending.pop() {
        if path.is_empty() || depth > 8 || !seen.insert((path, name.clone())) {
            continue;
        }
        let x = exports
            .entry(path)
            .or_insert_with(|| named_exports(path, modules));
        // Check additional declarators once on a named miss, before falling
        // through to star exports that a local binding can shadow.
        if x.check_variables && name != "default" && !x.named.contains_key(&name) {
            x.check_variables = false;
            if let Some(file) = modules.file(path) {
                for binding in specs::exported_variables(file, modules.scope_timeout_us()) {
                    x.named.insert(binding.clone(), (path, binding));
                }
            }
        }
        if let Some(&(target, ref local)) = x.named.get(&name) {
            if target == path {
                targets.push((target, local.clone()));
            } else {
                pending.push((target, local.clone(), depth + 1));
            }
        } else if name == "default" {
            // Resolve the default at its leaf, never through export *.
            targets.push((path, name));
        } else {
            pending.extend(
                x.stars
                    .iter()
                    .rev()
                    .map(|&star| (star, name.clone(), depth + 1)),
            );
        }
    }
    targets
}

impl<'a> Vue<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn spec_edges(
        &self,
        f: &File,
        tests: &specs::Specs,
        bindings: &imports::Bindings,
        modules: &modules::Modules<'a>,
        stores: &crate::syntax::js_scopes::stores::Stores<'a>,
        methods: &Methods<'a>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let members: HashMap<_, _> = stores
            .uses
            .iter()
            .filter(|u| u.call && (!u.factory || !u.member.is_empty()))
            .map(|u| (u.pos, u))
            .collect();
        let mut vuex = HashMap::new();
        let mut defaults = HashMap::new();
        let mut exports = HashMap::new();
        // Only consider modules actually resolved for this import, including
        // re-exports. Reject ambiguity even when the names are identical.
        let mut imported = |s: &specs::Subject| -> Option<&'a Symbol> {
            let mut target = None;
            let candidates = if let Some(module) = tests.namespaces.get(s.local) {
                if !s.group.is_empty() || s.member.is_empty() {
                    return None;
                }
                let (i, ..) = modules.resolve(&f.path, module)?;
                spec_targets(modules.path(i), s.member, modules, &mut exports)
            } else {
                let b = bindings.get(s.local)?;
                let name = if tests.defaults.contains(s.local) {
                    "default"
                } else {
                    b.js_authored_member.as_deref().unwrap_or(s.local)
                };
                if b.raw.len() == 1 {
                    let (i, ..) = modules.resolve(&f.path, &b.raw[0])?;
                    spec_targets(modules.path(i), name, modules, &mut exports)
                } else {
                    b.resolved.iter().map(|&p| (p, name.to_owned())).collect()
                }
            };
            for (path, name) in candidates {
                if specs::spec_path(path) {
                    continue;
                }
                let Some(file) = modules.file(path) else {
                    continue;
                };
                let kind = match s.group {
                    "actions" => "action",
                    "getters" => "getter",
                    "mutations" => "mutation",
                    "mount" | "vm" | "" => "",
                    _ => return None,
                };
                if !kind.is_empty() {
                    if !tests.defaults.contains(s.local) {
                        return None;
                    }
                    let index = vuex.entry(path).or_insert_with(|| {
                        let mut index = Vue::default();
                        index.index(file, &resolver::masked(source(file)), "");
                        index
                    });
                    if let Some(&Some(to)) = index.members.get(&(kind, s.member.to_owned())) {
                        if target.replace(to).is_some() {
                            return None;
                        }
                    }
                    continue;
                }
                let default = name == "default";
                let name = if default && file.language != "Vue" {
                    *defaults
                        .entry(path)
                        .or_insert_with(|| modules.default_binding(path).unwrap_or(""))
                } else {
                    name.as_str()
                };
                for to in &file.symbols {
                    if !to.container_id.is_empty() {
                        continue;
                    }
                    if matches!(s.group, "mount" | "vm") {
                        if !(to.kind == "component" && default
                            || to.kind == "variable" && to.name == name)
                        {
                            continue;
                        }
                    } else if to.name != name
                        || !(to.kind == "function"
                            || matches!(
                                to.vue.as_deref(),
                                Some(VueDeclaration::Factory { pinia: true, .. })
                            ))
                    {
                        continue;
                    }
                    if target.replace(to).is_some() {
                        return None;
                    }
                }
            }
            if s.group == "vm" {
                return methods.get(target?.id.as_str())?.get(s.member).copied();
            }
            target
        };
        let mut seen = HashSet::new();
        for subject in tests.subjects() {
            let mut cover = |to: &'a Symbol, detail: &str| {
                if specs::spec_path(&to.file_path) || !seen.insert(&to.id) {
                    return;
                }
                let from = Symbol {
                    id: f.id.clone(),
                    file_path: f.path.as_str().into(),
                    start_line: subject.line,
                    end_line: subject.line,
                    ..Default::default()
                };
                emit(script_relation(
                    &from,
                    to,
                    "TESTS",
                    "test callback exercises an imported subject",
                    "test_call",
                    detail,
                ));
            };
            if let Some(u) = members.get(&subject.pos) {
                if let Some(to) = stores.target(u, &self.declarations) {
                    if !u.factory {
                        cover(to, &subject.detail);
                        continue;
                    }
                    // useStore().save() and useStore() start at the same byte.
                    cover(to, &format!("{}().{}", u.root, u.member));
                }
            }
            if let Some(to) = imported(&subject) {
                cover(to, &subject.detail);
            }
        }
    }
}
