use super::*;

impl<'a> Index<'a> {
    pub(in crate::edges) fn prepare_js_constructors(
        &mut self,
        file: &'a File,
        modules: &modules::Modules<'a>,
        summary: crate::syntax::js_scopes::ExportSummary,
    ) {
        self.declared.replaced_methods.extend(
            summary
                .replaced_methods
                .into_iter()
                .map(|pos| (file.path.as_str(), pos)),
        );
        if let Some(starts) = summary.commonjs_object {
            let mut methods = HashMap::new();
            if !starts.is_empty() {
                for symbol in &file.symbols {
                    if symbol.kind == "method" && starts.contains(&symbol.source_start_byte) {
                        methods.insert(symbol.name.trim_matches(['\'', '"']), symbol);
                    }
                }
            }
            self.declared.commonjs_objects.insert(&file.path, methods);
        }
        if summary.instances.is_empty() {
            return;
        }
        let mut bindings =
            imports::template_bindings(file, &String::from_utf8_lossy(&file.content), modules);
        for (name, ty) in summary.instances {
            if let Some((local, binding)) = bindings.remove_entry(&ty) {
                self.declared
                    .js_constructors
                    .entry(&file.path)
                    .or_default()
                    .insert(local, binding);
            }
            self.declared
                .js_instances
                .entry(name)
                .or_default()
                .push((&file.path, ty));
        }
    }
}
impl<'a> Calls<'a> {
    // All exporting modules are scanned before call resolution, including
    // those later in the inventory than the importer.
    pub(in crate::edges::full_calls::receivers) fn js_namespace(
        &self,
        idx: &Index<'_>,
        binding: &imports::Binding<'_>,
    ) -> bool {
        binding.js_namespace
            || binding.js_whole_require
                && binding
                    .resolved
                    .iter()
                    .any(|path| idx.declared.commonjs_objects.contains_key(path))
    }

    pub(in crate::edges::full_calls::receivers) fn commonjs_object<'s>(
        &self,
        idx: &'s Index<'a>,
        receiver: &str,
    ) -> Option<&'s HashMap<&'a str, &'a Symbol>> {
        Self::bound_commonjs_object(idx, self.bindings.get(receiver)?)
    }

    pub(in crate::edges::full_calls::receivers) fn bound_commonjs_object<'s, 'i>(
        idx: &'s Index<'i>,
        binding: &imports::Binding<'_>,
    ) -> Option<&'s HashMap<&'i str, &'i Symbol>> {
        if !binding.js_whole_require || binding.resolved.len() != 1 {
            return None;
        }
        idx.declared
            .commonjs_objects
            .get(*binding.resolved.iter().next()?)
    }

    // The declaration must be unique within the imported module. An alias
    // refers to the exported spelling, not to a same-named local.
    pub(in crate::edges::full_calls::receivers) fn js_singleton<'s>(
        &self,
        idx: &'s Index<'_>,
        receiver: &str,
    ) -> Option<(&'s str, &'s str)> {
        let binding = self.bindings.get(receiver)?;
        if binding.js_namespace || binding.js_whole_require {
            return None;
        }
        let name = binding
            .js_export_key
            .as_deref()
            .or(binding.member.as_deref())
            .unwrap_or(receiver);
        let mut declarations = idx
            .declared
            .js_instances
            .get(name)?
            .iter()
            .filter(|(path, _)| binding.matches_call(&self.source.path, path));
        match (declarations.next(), declarations.next()) {
            (Some((path, ty)), None) => Some((ty, path)),
            _ => None,
        }
    }
}

impl<'a> Calls<'a> {
    pub(super) fn script_aliases(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        vars: &mut Variables,
    ) {
        if let Some(scan) = self.js.get(self.source.path.as_str()) {
            let class = from.qualified_name.rsplit_once('.').map(|(class, _)| class);
            let start = offset;
            let end = start + block.len();
            for (name, entries) in &scan.aliases {
                let local = entries
                    .iter()
                    .filter(|e| start <= e.scope.start && e.scope.end <= end);
                let commonjs = self.commonjs_object(idx, name).is_some();
                if !local
                    .clone()
                    .any(|e| e.ty == "this" && class.is_some() || commonjs && !e.ty.is_empty())
                {
                    continue;
                }
                vars.methods.remove(name);
                let shadows = vars.shadows.entry(name.clone()).or_default();
                for entry in local {
                    let range = entry.scope.start - start..entry.scope.end - start;
                    let visible = entry.initialized.saturating_sub(start).max(range.start);
                    // The lexical binding hides an outer value even before initialization.
                    if visible > range.start {
                        shadows.push(variables::Shadow {
                            range: range.start..visible,
                            ty: String::new(),
                            source: Source::Local,
                            rust: None,
                        });
                    }
                    shadows.push(variables::Shadow {
                        range: visible..range.end,
                        ty: match entry.ty.as_str() {
                            "this" if entry.this_owner == Some(from.source_start_byte) => class
                                .map(hierarchy::last_segment)
                                .unwrap_or_default()
                                .to_owned(),
                            "this" => String::new(),
                            _ => entry.ty.clone(),
                        },
                        source: Source::Local,
                        rust: None,
                    });
                }
            }
        }
    }
}

impl<'a> Calls<'a> {
    pub(super) fn script_instance(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        c: &regex::Captures<'_>,
    ) -> Option<&'a Symbol> {
        let Some((ty, path)) = self.js_singleton(idx, &c[1]) else {
            return None;
        };
        let at = from.source_start_byte + c.get(1).unwrap().start();
        if ty.is_empty()
            || self
                .js
                .get(self.source.path.as_str())
                .is_none_or(|scan| scan.shadows_receiver(&c[1], at))
        {
            return None;
        }
        let imported = idx
            .declared
            .js_constructors
            .get(path)
            .and_then(|bindings| bindings.get(ty));
        let name = imported.and_then(|b| b.member.as_deref()).unwrap_or(ty);
        let mut targets = self.named(name).filter(|s| {
            is_type(s)
                && !s.local
                && imported.map_or(s.file_path == path, |b| {
                    !self.js_namespace(idx, b) && b.matches_call(path, &s.file_path)
                })
        });

        let target = targets.next()?;
        targets.next().is_none().then_some(target)
    }
}

#[test]
fn typescript_object_siblings_do_not_shadow_array_methods() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "table.ts".into(),
            id: "file:table.ts".into(),
            language: "TypeScript".into(),
            content: br#"export const table: Record<string, Function> = <any>{
    map() { return 1 },
    run(...args: unknown[]) { return args.map(x => x) },
    local() { return this.map() }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let names: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();
    let mut callers = vec![];
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && names.get(&r.to_id).is_some_and(|name| name == "map") {
                callers.push(names[&r.from_id].as_str());
            }
        },
        None,
    );
    assert_eq!(callers, ["local"]);
}
