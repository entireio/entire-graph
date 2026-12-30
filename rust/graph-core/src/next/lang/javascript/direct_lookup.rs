use super::*;

impl Calls<'_> {
    pub(super) fn script_global(&self, from: Option<&Symbol>, s: &Symbol) -> bool {
        match s.language.as_str() {
            // A component's script is module scoped. A Vue script can
            // still declare globals inside declare global.
            "Svelte" | "Astro" => false,
            "JavaScript" | "TypeScript" | "Vue" => {
                !self.js_shadowed(from, &s.name) && self.js_visible(from, s)
            }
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
        let source = self.modules.file(&self.source.path).unwrap_or(self.source);
        let mut sites = own
            .calls
            .iter()
            .filter_map(|site| {
                let (callee, at) = site.read(&source.content);
                (callee == name && inside(at)).then_some(at)
            })
            .peekable();
        sites.peek().is_some()
            && sites.all(|at| {
                own.bindings
                    .iter()
                    .any(|(bound, scope)| bound == name && scope.contains(&at))
            })
    }

    pub(in crate::edges) fn module_facts<'c>(
        &self,
        cache: &'c mut HashMap<String, Option<crate::syntax::js_scopes::ModuleFacts>>,
        path: &str,
    ) -> Option<&'c crate::syntax::js_scopes::ModuleFacts> {
        js_calls::module_facts(
            self.modules,
            self.scope_timeout,
            self.scope_failures,
            cache,
            path,
        )
    }
}

impl Calls<'_> {
    pub(super) fn script_local_calls(
        &self,
        from: Option<&Symbol>,
        name: &str,
        allow_methods: bool,
        sites: &crate::syntax::js_scopes::ScopedUse,
        targets: &mut Vec<Relation>,
    ) {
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
    }
}
