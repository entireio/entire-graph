use super::*;

impl<'a> Calls<'a> {
    // The bare-call scanner excludes names after a dot. Resolve a qualified
    // new expression as a type path, never as a call to its final identifier.
    pub(in crate::edges::full_calls) fn java_qualified_constructors(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        full: bool,
        emit: &mut dyn FnMut(Relation),
    ) {
        if !block.contains("new") || !block.contains('.') {
            return;
        }
        let masked = resolver::masked(block);
        let mut seen = HashSet::new();
        for cap in re!(r"\bnew\s+((?:[\w$]+\s*\.\s*)+[\w$]+)\s*(?:<[^;{}()]*>\s*)?\(")
            .captures_iter(&masked)
        {
            let site = offset + cap.get(1).unwrap().start();
            // Java call blocks span whole lines, including adjacent methods.
            if !(from.source_start_byte..from.source_end_byte).contains(&site) {
                continue;
            }
            let name: String = cap[1].split_whitespace().collect();
            let (choice, _) = self.receiver_types(false, self.source, from, &name);
            choice.emit_constructor(|to, confidence, reason, resolution| {
                let first = seen.insert(&to.id);
                if !first && self.sites.is_none() {
                    return;
                }
                let mut edge = resolved_call(from, to, confidence, reason, "module", resolution);
                edge.kind = "CONSTRUCTS".into();
                if let Some(output) = self.sites {
                    let terminal = name.rsplit('.').next().unwrap();
                    output.token(
                        &edge,
                        terminal,
                        offset + cap.get(1).unwrap().end() - terminal.len(),
                    );
                }
                if !first {
                    return;
                }
                if full {
                    let line = self.line_starts.partition_point(|&start| start <= site);
                    edge.evidence.push(Evidence::new(
                        "call_site",
                        &from.file_path,
                        line,
                        line,
                        &cap[1],
                    ));
                }
                emit(edge);
            });
        }
    }

    pub(super) fn kotlin_shadow_types(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        stripped: &str,
        offset: usize,
        vars: &mut Variables,
    ) {
        let names_type = |name: &str| self.named(name).any(is_type);
        let call = |receiver: Option<&str>, name: &str| {
            self.kotlin_call_type(idx, &from.file_path, &from.container_id, receiver, name)
        };
        // The bindings the syntax tree scopes over this body; without a
        // tree only the signature's parameters and the class's
        // properties shadow.
        let facts = idx.kotlin_facts(self.source);
        let bindings = facts
            .as_deref()
            .map(|f| kotlin::visible(f, offset, stripped.len()))
            .unwrap_or_default();
        let declared = |ty: &str, at: usize| self.kotlin_declared_type(idx, from, ty, at);
        // A type spelled at a file byte, read through the type parameters
        // visible there: a bound, unknown for an unbounded one, or the
        // name itself.
        let scoped = |ty: &str, at: usize| -> String {
            match facts.as_deref().and_then(|f| {
                crate::syntax::kotlin_members::type_parameters_at(&f.members, at).remove(ty)
            }) {
                Some(bound) => bound,
                None => ty.to_owned(),
            }
        };
        // The class around the function, found by the tree.
        let class = self.kotlin_facts(idx, from).and_then(|(f, at)| {
            crate::syntax::kotlin_members::enclosing_class(&f.members, at).map(|c| c.range.0)
        });
        vars.shadows = kotlin::shadows(
            from,
            self.source,
            stripped,
            offset,
            &bindings,
            class,
            &vars.methods,
            &vars.properties,
            names_type,
            &call,
            &declared,
            &scoped,
        );
        // A type parameter named like a type is that parameter in its
        // declaration's scope: read it as its bound, or as unknown.
        let container = from.qualified_name.rsplit_once('.').and_then(|(owner, _)| {
            self.named(owner.rsplit('.').next().unwrap())
                .find(|s| s.id == from.container_id)
        });
        // One scope for every type name a binding here is resolved by:
        // the type parameters the syntax tree makes visible where the
        // function is declared (its own, its class's, and each enclosing
        // declaration's it sees). A property resolved its type where it
        // is declared, so only the class-level part applies to the
        // class's own properties.
        let class: HashMap<String, String> = container
            .and_then(|c| self.kotlin_class_type_parameters(idx, c))
            .map(|all| all.into_iter().filter(|(n, _)| names_type(n)).collect())
            .unwrap_or_default();
        let function: HashMap<String, String> = self
            .kotlin_scope_type_parameters(idx, from)
            .map(|all| all.into_iter().filter(|(n, _)| names_type(n)).collect())
            .unwrap_or_default();
        // Without a tree nothing says which declaration binds a name: a
        // binding that shadows is of unknown type, never a guess.
        if facts.is_none() {
            for s in vars.shadows.values_mut().flatten() {
                s.ty.clear();
            }
        }
        if !function.is_empty() || !class.is_empty() {
            let own = |name: &str| {
                idx.field_declaration(&from.container_id, name)
                    .is_some_and(|f| f.container_id == from.container_id)
            };
            // The shadows were read where each binding is declared (see
            // `kotlin::shadows`); the flat map still needs this scope.
            let bindings = vars
                .methods
                .iter_mut()
                .map(|(name, (ty, source))| (name.as_str(), ty, *source));
            for (name, ty, source) in bindings {
                // A property's or a factory's type was written where
                // it is declared, outside this function.
                let property = matches!(source, Source::Property);
                if matches!(source, Source::Factory) {
                    continue;
                }
                let bound = (!property)
                    .then(|| function.get(ty.as_str()))
                    .flatten()
                    .or_else(|| (!property || own(name)).then(|| class.get(ty.as_str()))?);
                if let Some(bound) = bound {
                    ty.clone_from(bound);
                }
            }
        }
        // A qualified type, as in `val Fallback = b.Other`, names its own
        // declaration, never a same-named type nearer the caller.
        for s in vars.shadows.values_mut().flatten() {
            if s.ty.contains('.') && !s.ty.contains(':') {
                s.ty = self.kotlin_qualified_type(from, &s.ty);
            }
        }
    }
}
