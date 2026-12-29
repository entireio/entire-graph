use super::*;
impl Binding<'_> {
    /// One unambiguous "from mod import name [as local]" or "mod.name".
    pub(in crate::edges) fn python_member<'s>(
        &'s self,
        local: &'s str,
        attribute: Option<&'s str>,
    ) -> Option<(&'s str, &'s str)> {
        let [module] = self.raw.as_slice() else {
            return None;
        };
        if self.module != attribute.is_some() {
            return None;
        }
        // An unaliased dotted import binds the root package. An alias
        // or a from-import of a submodule binds the submodule itself.
        let module = if self.module {
            self.python_modules.first()?
        } else {
            module
        };
        let member = attribute
            .unwrap_or_else(|| self.python_aliases.first().map_or(local, |(_, name)| name));
        Some((module, member))
    }

    pub fn python(module: &str, name: &str) -> Self {
        let spec = if module.trim_matches('.').is_empty() {
            format!("{module}{name}")
        } else {
            module.to_owned()
        };
        Self {
            policy: ImportMatch::Python,
            raw: vec![spec],
            ..Default::default()
        }
    }
}
fn python_from(content: &str, mut visit: impl FnMut(&str, &str, usize)) {
    let joined =
        re!(r"\\\r?\n").replace_all(content, |c: &regex::Captures<'_>| " ".repeat(c[0].len()));
    for c in
        re!(r"(?m)^[ \t]*from[ \t]+([A-Za-z0-9_.]+)[ \t]+import\b[ \t]*").captures_iter(&joined)
    {
        let (Some(prefix), Some(module)) = (c.get(0), c.get(1)) else {
            continue;
        };
        let tail = &joined[prefix.end()..];
        let items = if let Some(list) = tail.strip_prefix('(') {
            // Recover at the next statement when a continued import
            // never closes. A later function's ')' is not its terminator.
            let Some(items) = re!(r"^((?:[^()#:;]|#[^\n]*)*)\)").captures(list) else {
                continue;
            };
            let Some(items) = items.get(1).map(|m| m.as_str()) else {
                continue;
            };
            if items
                .lines()
                .any(|line| line.trim_start().starts_with("from "))
            {
                continue;
            }
            items
        } else {
            tail.split([';', '\n', '#']).next().unwrap_or_default()
        };
        visit(module.as_str(), items, prefix.start());
    }
}

pub(super) fn scan<'a>(
    f: &File,
    content: &str,
    specs: &mut ImportSpecs,
    modules: &modules::Modules<'a>,
    bindings: &mut Bindings<'a>,
) {
    let mut bind =
        |local: &str, spec: &str, target: Option<&str>, member: &str, top_level: bool| {
            if local.is_empty() {
                return;
            }
            let entry = bindings.entry(local.into()).or_default();
            entry.policy = ImportMatch::Python;
            entry.python_top_level |= top_level;
            entry.raw.push(spec.to_owned());
            entry.module |= member.is_empty() || target.is_some();
            if modules.full() && member != local {
                entry
                    .python_aliases
                    .push((spec.to_owned(), member.to_owned()));
            }
            if let Some((i, ..)) = modules.resolve(&f.path, spec) {
                entry.resolved.insert(modules.path(i));
            } else if !spec.starts_with('.')
                && modules.in_python_package(&f.path)
                && modules.resolve(&f.path, &format!(".{spec}")).is_some()
            {
                // Prevent suffix matching from restoring an implicit relative import.
                entry.missing_alias = true;
            }
            if let Some(name) = target {
                if name.starts_with('.') {
                    if let Some((i, ..)) = modules.resolve(&f.path, name) {
                        let path = stem(modules.path(i));
                        entry.python_modules.push(
                            path.strip_suffix("/__init__")
                                .unwrap_or(path)
                                .replace('/', "."),
                        );
                    }
                } else {
                    entry.python_modules.push(name.to_owned());
                }
            }
        };
    // Control-flow suites such as TYPE_CHECKING and try/except are
    // module scope unless a function or class encloses the import.
    // Build the owner ranges lazily for indented imports only.
    let owners = std::cell::OnceCell::new();
    let module_scope = |at: usize| {
        if (at == 0 || content.as_bytes().get(at - 1) == Some(&b'\n'))
            && !matches!(content.as_bytes().get(at), Some(b' ' | b'\t'))
        {
            return true;
        }
        let (lines, ranges) = owners.get_or_init(|| {
            let lines = content
                .match_indices('\n')
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            let mut ranges = f
                .symbols
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "class" | "method" | "function"))
                .map(|s| (s.start_line, s.end_line))
                .collect::<Vec<_>>();
            ranges.sort_unstable();
            let mut last = 0;
            for (_, end) in &mut ranges {
                last = last.max(*end);
                *end = last;
            }
            (lines, ranges)
        });
        let line = lines.partition_point(|&i| i < at) + 1;
        let i = ranges.partition_point(|&(start, _)| start <= line);
        i == 0 || ranges[i - 1].1 < line
    };
    // A statement can appear after a colon or semicolon. Use only parsed
    // statements when the tree is available, including for multiline forms.
    let statements = || {
        f.import_sites
            .iter()
            .flat_map(|sites| sites.declarations.iter())
            .filter_map(|(&at, span)| content.get(span.clone()).map(|s| (at, s)))
            .chain(f.import_sites.is_none().then_some((0, content)))
    };
    for (base, text) in statements() {
        let joined =
            re!(r"\\\r?\n").replace_all(text, |c: &regex::Captures<'_>| " ".repeat(c[0].len()));
        for c in re!(r"(?m)^[ \t]*import\s+([^\n#]+)").captures_iter(&joined) {
            let Some(statement) = c.get(0) else {
                continue;
            };
            let offset = base + statement.start();
            for (i, item) in c[1].split(',').enumerate() {
                let item = item.trim();
                let Some(name) = re!(r"^[A-Za-z0-9_.]+").find(item).map(|s| s.as_str()) else {
                    continue;
                };
                if (i == 0 || modules.resolve(&f.path, name).is_some())
                    && !name.trim_matches('.').is_empty()
                {
                    specs.record(f, name, offset);
                }
                let alias = item[name.len()..].trim().strip_prefix("as ").and_then(|s| {
                    re!(r"^[A-Za-z_]\w*")
                        .find(s.trim_start())
                        .map(|m| m.as_str())
                });
                let first = name.split('.').next().unwrap_or_default();
                let local = alias.unwrap_or(first);
                bind(
                    local,
                    name,
                    Some(if alias.is_some() { name } else { first }),
                    "",
                    module_scope(offset),
                );
            }
        }
    }
    let mut from = |module: &str, items: &str, offset| {
        let parent = modules.resolve(&f.path, module);
        let relative = module.trim_matches('.').is_empty();
        if !relative {
            specs.record(f, module, offset);
        }
        for item in items
            .lines()
            .flat_map(|line| line.split('#').next().unwrap_or_default().split(','))
        {
            let (name, local) = names(item);
            if name.is_empty() || name == "*" {
                continue;
            }
            let child = if relative {
                format!("{module}{name}")
            } else {
                format!("{module}.{name}")
            };
            // Python loads a child only when the initializer does not
            // already expose an attribute of this name.
            if parent.is_some_and(|(i, ..)| modules.python_attribute(i, name)) {
                bind(local, module, None, name, module_scope(offset));
                continue;
            }
            let resolved_child = modules.resolve(&f.path, &child).is_some();
            if relative || !module.contains('.') || (resolved_child && parent.is_some()) {
                specs.record(f, &child, offset);
            }
            let submodule =
                (resolved_child || modules.python_module_exists(&child)).then_some(child.as_str());
            bind(
                local,
                if relative || resolved_child {
                    &child
                } else {
                    module
                },
                submodule,
                name,
                module_scope(offset),
            );
        }
    };
    for (base, statement) in statements() {
        python_from(statement, |module, items, at| {
            from(module, items, base + at)
        });
    }
    if let Some(sites) = &f.import_sites {
        for (&at, loader) in &sites.loaders {
            specs.record(f, &loader.target, at);
        }
    }
}

pub(super) fn relative_path(path: &str, base: &str, s: &str) -> bool {
    // In a bare relative import, each dot after the first
    // moves up a package. This also applies to foreign targets
    // that are not in the Python module registry.
    let module = s.trim_start_matches('.');
    let mut dir = directory(path);
    for _ in 1..s.len() - module.len() {
        if dir.is_empty() {
            return false;
        }
        dir = directory(dir);
    }
    let key = modules::clean(dir, &module.replace('.', "/"));
    base == key || base.strip_suffix("/__init__") == Some(key.as_str())
}
