use super::*;

impl<'a> Declarations<'a> {
    pub(super) fn php_declarations(
        &mut self,
        file: &'a File,
        type_imports: &type_imports::Index<'a>,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<Diagnostic>,
    ) {
        let source = crate::edges::edge_source(file);
        let mut php = if crate::syntax::php_scopes::needs_scopes(&source) {
            match crate::syntax::php_scopes::Scopes::new(file, &source, budget) {
                Ok(scopes) => Some(scopes),
                Err(diagnostic) => {
                    // The declaration pass still knows direct methods. Missing
                    // composition facts cannot justify falling back to a parent
                    // method or property that a trait may have overridden.
                    for owner in &file.symbols {
                        if matches!(owner.kind.as_str(), "class" | "trait" | "enum") {
                            self.traits.insert(&owner.id, None);
                        }
                    }
                    failures.push(diagnostic);
                    return;
                }
            }
        } else {
            None
        };
        for (s, text) in declaration_texts(file, &source) {
            let text = source
                .get(s.source_start_byte..s.source_end_byte)
                .filter(|t| !t.is_empty())
                .unwrap_or(text);
            if matches!(s.kind.as_str(), "class" | "trait" | "enum") {
                let properties = if let Some(scopes) = &php {
                    let Some(class) = scopes.classes.get(&s.source_start_byte) else {
                        continue;
                    };
                    if !class.traits.is_empty() {
                        // Bind each direct use at its own declaration, before
                        // traversing any class or nested trait from a caller.
                        self.traits
                            .insert(&s.id, php_trait_uses(type_imports, file, s, &class.traits));
                    }
                    dynamic::php_properties(&class.properties.join("\n"))
                } else {
                    dynamic::php_properties(text)
                };
                self.properties.insert(
                    &s.id,
                    PhpProperties {
                        owner: s,
                        types: properties,
                    },
                );
                continue;
            }
            if !matches!(s.kind.as_str(), "method" | "function") {
                continue;
            }
            // A PHP trait method ending in a semicolon requires an
            // implementation. PHP signatures omit the terminator.
            if s.kind == "method" && text.trim_end().ends_with(';') {
                self.php_requirements.insert(&s.id);
            }
            if let Some(spans) = php
                .as_mut()
                .and_then(|p| p.interpolations.remove(&s.source_start_byte))
            {
                self.php_interpolations.insert(&s.id, spans);
            }
            let code = dynamic::php_mask(text);
            if re!(r"\breturn\s+new\s+static\s*[(;]").is_match(&code) {
                self.late_static.insert(&s.id);
            }
            for doc in php
                .as_ref()
                .and_then(|p| p.docs.get(&s.source_start_byte))
                .into_iter()
                .flatten()
            {
                for c in re!(r"@(?:param|var)\s+\??(\\?(?:\w+\\)*[A-Z]\w*)(?:\|null)?\s+\$(\w+)")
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
    pub(super) fn php_declared(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        owner: &str,
        vars: &mut Variables,
        send: &mut SendCall<'_>,
    ) {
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
        for c in re!(r"\b(\w+)::(\w+)\s*\([^()]*\)\s*\??->\s*(\w+)\s*\(").captures_iter(block) {
            let class = if matches!(&c[1], "static" | "self") {
                owner
            } else {
                let Some(ty) = self.nearest(idx, from, &c[1], None) else {
                    continue;
                };
                &ty.id
            };
            if idx
                .lookup(class, &c[2])
                .is_some_and(|(m, _)| idx.declared.late_static.contains(m.id.as_str()))
            {
                let Some(method) = c.get(3) else {
                    continue;
                };
                send(class, token(method), c[0].trim_end_matches('('));
            }
        }
        for c in re!(r"\bnew\s+static\s*\([^()]*\)\s*\)?\s*->\s*(\w+)\s*\(").captures_iter(block) {
            let Some(method) = c.get(1) else {
                continue;
            };
            send(owner, token(method), c[0].trim_end_matches('('));
        }
    }
}
