use super::*;

impl<'a> Index<'a> {
    pub(in crate::edges) fn prepare_python(
        &mut self,
        file: &'a File,
        initializer: Option<crate::syntax::python_scopes::Scopes>,
    ) -> Option<crate::syntax::python_scopes::Scopes> {
        let mut scopes = if let Some(scopes) = initializer {
            scopes
        } else {
            let source = String::from_utf8_lossy(&file.content);
            // Only pre-scan possible singleton exporters. The scope walker
            // checks actual syntax and rejects rebindings before emitting.
            if !re!(r"(?m)^[a-zA-Z_]\w*[ \t]*=[ \t]*[A-Z]\w*[ \t]*\(").is_match(&source) {
                return None;
            }
            crate::syntax::python_scopes::Scopes::for_file(file, &source, false)
        };
        for (name, ty, module) in std::mem::take(&mut scopes.singletons) {
            self.declared
                .python_globals
                .entry(name)
                .or_default()
                .push((&file.path, ty, module));
        }
        Some(scopes)
    }
}

// Python package siblings are distinct modules even when their classes
// and exports have the same names. Relative imports resolve at the importer.
pub(super) fn python_module<'a>(from: &'a str, module: &str) -> impl Fn(&str) -> bool + 'a {
    let relative = module
        .starts_with('.')
        .then(|| imports::Binding::python(module, ""));
    let suffix = module.replace('.', "/");
    move |path| {
        if let Some(binding) = &relative {
            return binding.matches(from, path);
        }
        let base = stem(path);
        let base = base.strip_suffix("/__init__").unwrap_or(base);
        base == suffix
            || base
                .strip_suffix(&suffix)
                .is_some_and(|prefix| prefix.ends_with('/'))
    }
}

impl<'a> Calls<'a> {
    // Only the restored call heads in formatted strings need this guard.
    // The generic suffix lookup can confuse statistics with my_statistics.
    pub(in crate::edges::full_calls) fn python_interpolated_target(
        &self,
        open: Option<usize>,
        binding: &imports::Binding<'_>,
        path: &str,
    ) -> bool {
        let (Some(open), Some(scopes)) = (open, self.py.as_ref()) else {
            return true;
        };
        let calls = &scopes.interpolated_calls;
        let i = calls.partition_point(|span| span.start <= open);
        if i == 0 || calls[i - 1].end != open + 1 || !binding.module {
            return true;
        }
        binding.resolved.contains(path)
            || binding
                .raw
                .iter()
                .any(|module| python_module(&self.source.path, module)(path))
    }

    pub(in crate::edges::full_calls) fn python_singleton<'s>(
        &self,
        idx: &'s Index<'_>,
        member: &str,
        module: &str,
    ) -> Option<(&'s str, &'s str, &'s str)> {
        let candidates = idx.declared.python_globals.get(member)?;
        let matches = python_module(&self.source.path, module);
        let mut globals = candidates.iter().filter(|(path, _, _)| matches(path));
        match (globals.next(), globals.next()) {
            (Some((path, ty, module)), None) => Some((ty, path, module)),
            _ => None,
        }
    }

    pub(in crate::edges::full_calls) fn python_object_name(
        &self,
        idx: &Index<'_>,
        receiver: &str,
    ) -> bool {
        let Some(binding) = self.bindings.get(receiver) else {
            return false;
        };
        *binding.python_has_object.get_or_init(|| {
            binding
                .raw
                .iter()
                .any(|spec| self.python_singleton(idx, receiver, spec).is_some())
                || binding
                    .python_aliases
                    .iter()
                    .any(|(spec, member)| self.python_singleton(idx, member, spec).is_some())
        })
    }

    pub(in crate::edges::full_calls::receivers) fn python_imported_class(
        &self,
        idx: &Index<'a>,
        from: &Symbol,
        member: &str,
        module: &str,
        method: &str,
    ) -> Option<&'a Symbol> {
        if member.is_empty() || self.python_singleton(idx, member, module).is_some() {
            return None;
        }
        let origin = self.modules.python_origin(&from.file_path, module, member);
        let member = origin.map_or(member, |(_, original)| original);
        let matches = python_module(&from.file_path, module);
        let mut classes = self.named(member).filter(|s| {
            s.kind == "class"
                && !s.local
                && s.container_id.is_empty()
                && origin.map_or_else(|| matches(&s.file_path), |(path, _)| path == s.file_path)
        });
        let (Some(class), None) = (classes.next(), classes.next()) else {
            return None;
        };
        idx.lookup(&class.id, method).map(|(to, _)| to)
    }
}

impl<'a> Calls<'a> {
    pub(super) fn python_instance(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        c: &regex::Captures<'_>,
        offset: usize,
    ) -> Option<&'a Symbol> {
        let open = offset + c.get(0)?.end() - 1;
        let Some((member, spec)) = self
            .py
            .as_ref()
            .and_then(|py| py.imported_receiver(&from.id, open))
        else {
            return None;
        };
        let Some((ty, path, module)) = self.python_singleton(idx, member, spec) else {
            return None;
        };
        // A Python instance can have a shadowed or unbound constructor.
        if ty.is_empty() {
            return None;
        }
        let imported = python_module(path, module);
        let mut targets = self.named(ty).filter(|s| {
            s.language == "Python"
                && is_type(s)
                && !s.local
                && s.container_id.is_empty()
                && if module.is_empty() {
                    s.file_path == path
                } else {
                    imported(&s.file_path)
                }
        });

        let target = targets.next()?;
        targets.next().is_none().then_some(target)
    }
}
