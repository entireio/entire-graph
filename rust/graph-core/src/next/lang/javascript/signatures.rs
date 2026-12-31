use super::*;

// A source binding determines the target before any short-name lookup.
// A missing member or a shadow must not fall through to another declaration.
pub(super) fn typescript_target<'a>(
    target: &Target,
    file: &'a File,
    from: &Symbol,
    inv: &'a Inventory,
    modules: &modules::Modules<'a>,
    all: &ByName<'a>,
    exports: &[std::sync::OnceLock<Option<typescript_types::TypePaths>>],
) -> Option<(&'a Symbol, &'static str)> {
    let at = |f: &'a File, start| {
        f.symbols
            .iter()
            .find(|to| to.source_start_byte == start && is_type(to))
    };
    let (module, path, query) = match target {
        Target::Local(start) => return Some((at(file, *start)?, "exact")),
        Target::Import {
            module,
            path,
            query,
        } => (module, path, *query),
    };
    let (module, ..) = modules.resolve(&file.path, module)?;
    // Resolve forwarding and aliases on the exported root, preserving
    // the rest of the path for lookup inside its declaring module.
    let (root, suffix) = path
        .split_once('.')
        .map_or((path.as_str(), None), |(root, tail)| (root, Some(tail)));
    let mut binding = imports::Binding::default();
    let (target, public) = imports::follow_js_member(
        modules,
        module,
        root,
        &mut binding.member,
        &mut binding.resolved,
        &mut binding.js_forwarders,
    );
    let member = binding.member.as_deref().unwrap_or(root);
    if inv.files[target].language == "TypeScript" {
        // A local alias has already been translated to its private name by
        // follow_js_member. Look up the public spelling in the export table.
        let public = public.as_deref().unwrap_or(member);
        let forwarded;
        let path = match suffix {
            Some(tail) if public == "*" => tail,
            Some(tail) if public != root => {
                forwarded = format!("{public}.{tail}");
                &forwarded
            }
            Some(_) => path.as_str(),
            None => public,
        };
        let lookup = |i: usize| {
            let source = &inv.files[i];
            let paths = exports[i]
                .get_or_init(|| {
                    typescript_types::exported_types(
                        source,
                        inv.scope_timeout.as_ref().map(|(micros, _)| *micros),
                    )
                })
                .as_ref()?;
            at(source, paths.resolve(path, query)?)
        };
        if let Some(to) = lookup(target) {
            return Some((to, "import_resolved"));
        }
        // Star exports never forward a default or a private local name.
        if public == "default" {
            return None;
        }
        let mut stars = HashSet::new();
        modules.follow(target, "*", 0, &mut stars);
        let mut matches = stars
            .into_iter()
            .filter_map(|path| modules.index(path))
            .filter(|&i| i != target && inv.files[i].language == "TypeScript")
            .filter_map(lookup);
        let to = matches.next()?;
        return matches.next().is_none().then_some((to, "import_resolved"));
    }
    if query || suffix.is_some() {
        return None;
    }
    modules.follow(target, member, 0, &mut binding.resolved);
    let candidates = all
        .get(member)?
        .iter()
        .copied()
        .filter(|to| is_type(to) && compatible(from, to));
    match modules
        .type_imports
        .choose(file, Some(from), member, Some(&binding), candidates)
    {
        type_imports::Choice::Bound(to) => Some((to, "import_resolved")),
        _ => None,
    }
}
