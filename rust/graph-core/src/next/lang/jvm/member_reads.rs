use super::*;

pub(super) fn class_literals(masked: &str, sites: &mut Vec<TypeSite>) {
    for c in re!(r"([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)\s*\.\s*class\b").captures_iter(masked) {
        let Some(m) = c.get(1) else {
            continue;
        };
        sites.push((
            m.start(),
            m.as_str().split_whitespace().collect(),
            "USES_TYPE",
            "class literal",
            false,
        ));
    }
}

pub(super) fn kotlin_literals(masked: &str, sites: &mut Vec<TypeSite>) {
    for c in re!(r"([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)*)\s*::\s*class\b").captures_iter(masked) {
        let Some(m) = c.get(1) else {
            continue;
        };
        sites.push((
            m.start(),
            m.as_str().split_whitespace().collect(),
            "USES_TYPE",
            "class literal",
            false,
        ));
    }
}

#[derive(Default)]
pub(super) struct JavaConstants {
    facts: Option<std::sync::Arc<crate::syntax::java_scopes::Members>>,
    imports: HashMap<String, Option<String>>,
}

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn java_constants(&mut self) -> JavaConstants {
        // A switch label is selected by the switch operand, even when a
        // static import brings a different enum's constant into scope.
        let mut java = None;
        let mut imports = HashMap::new();
        if self.masked.contains("switch") && self.masked.contains("case") {
            match crate::syntax::java_scopes::read_members(self.f, &self.text, self.budget) {
                Ok(facts) => java = facts,
                // Other constant reads do not depend on switch facts.
                Err(failure) => self.failures.push(failure),
            }
        }
        if re!(r"\bimport\s+static\b").is_match(&self.masked) {
            for import in java_header::java_class_header(&self.text).static_imports {
                if let Some(member) = import.member {
                    imports
                        .entry(member)
                        .and_modify(|owner: &mut Option<String>| {
                            if owner.as_ref() != Some(&import.class) {
                                *owner = None;
                            }
                        })
                        .or_insert(Some(import.class));
                }
            }
        }

        JavaConstants {
            facts: java,
            imports,
        }
    }

    pub(super) fn java_qualified_constant(
        &mut self,
        from: &'a Symbol,
        q: &str,
        name: &str,
        seen: &mut Seen<'a>,
        emit: &mut dyn FnMut(Relation),
    ) -> Option<MemberTarget<'a>> {
        let Some(qualifier) = java_qualifier(q) else {
            return None;
        };
        let at = q.len() - qualifier.len();
        let Some((ty, res)) = self.target(from, qualifier, at, Accept::Types) else {
            return None;
        };
        if ty.kind != "enum" && qualifier.contains('.') {
            return None;
        }
        let Some(member) = self.own_constant(ty, name) else {
            return None;
        };
        let root = qualifier.split('.').next().unwrap_or_default().trim();
        if !self.reads_at(at) || self.binds(from, root, at) {
            return None;
        }
        if ty.kind == "enum" && ty.id != from.id && seen.insert((from.id.as_str(), ty.id.as_str()))
        {
            emit(self.relation(
                from,
                ty,
                res,
                "USES_TYPE",
                "static member access",
                at,
                qualifier,
            ));
        }
        Some((member, res))
    }

    // The previous graph charged bare default constants from the enclosing
    // class to the annotation. Keep that owner for this unresolved case.
    // Qualified enum constants still belong to their element declaration.
    pub(super) fn java_constant_owner(&self, from: &'a Symbol, name: &str) -> &'a Symbol {
        if from.kind == "method" {
            if let Some(&owner) = self.by_id.get(from.container_id.as_str()) {
                if owner.kind == "annotation" && self.enclosing_constant(owner, name).is_some() {
                    return owner;
                }
            }
        }
        from
    }

    pub(super) fn java_bare_constant(
        &mut self,
        from: &'a Symbol,
        name: &str,
        at: usize,
        scope: &JavaConstants,
    ) -> Option<MemberTarget<'a>> {
        let java = &scope.facts;
        let imports = &scope.imports;
        // A resolved enum label is in the selector's namespace.
        // Even a same-named parameter cannot hide that member.
        let label = java.as_ref().and_then(|f| f.switch_labels.get(&at));
        let enum_case = label
            .and_then(Option::as_deref)
            .and_then(|ty| self.java_enum_constant(from, ty, name, at));
        let target = match label {
            // An enum can also declare ordinary static final fields.
            // Only field declarations, never enum cases, appear in
            // the scope reader's field map.
            Some(_) => enum_case.or_else(|| {
                self.enclosing_constant(from, name).filter(|(c, _)| {
                    java.as_ref()
                        .and_then(|f| f.fields.get(&c.source_start_byte))
                        .is_some_and(|fields| fields.contains_key(name))
                })
            }),
            None => self.enclosing_constant(from, name).or_else(|| {
                let owner = imports.get(name)?.as_deref()?;
                if self.binds(from, name, at) {
                    return None;
                }
                self.java_enum_constant(from, owner, name, at)
            }),
        };
        target.filter(|_| enum_case.is_some() || self.reads_at(at))
    }

    fn java_enum_constant(
        &mut self,
        from: &'a Symbol,
        owner: &str,
        name: &str,
        at: usize,
    ) -> Option<MemberTarget<'a>> {
        let (ty, res) = self.target(from, owner, at, Accept::Types)?;
        if ty.kind != "enum" {
            return None;
        }
        Some((self.own_constant(ty, name)?, res))
    }

    pub(super) fn java_sibling_constant(
        &self,
        ty: &Symbol,
        name: &str,
    ) -> Option<MemberTarget<'a>> {
        if ty.kind != "class"
            || self
                .declared?
                .get(&(ty.id.as_str(), name))
                .is_some_and(|members| members.iter().any(|m| m.kind == "field"))
        {
            return None;
        }
        let owner = self.by_id.get(ty.container_id.as_str())?;
        if owner.kind != "enum" || self.own_constant(owner, &ty.name)?.id != ty.id {
            return None;
        }
        self.own_constant(owner, name).map(|c| (c, "exact"))
    }
}

impl<'p, 'a> Pass<'p, 'a> {
    pub(super) fn kotlin_import(
        &self,
        name: &str,
        candidates: &Candidates<'_, 'a>,
    ) -> Option<Option<MemberTarget<'a>>> {
        let types = &self.modules.type_imports;
        let member = types.kotlin_imported_name(self.f, name)?;
        if member == name {
            return None;
        }
        let options = candidates
            .all
            .get(member)?
            .iter()
            .copied()
            .filter(|to| (candidates.accept)(to));
        Some(
            types
                .kotlin_type(self.f, candidates.from, name, options)
                .flatten()
                .map(|to| (to, "import_resolved")),
        )
    }
}

pub(super) fn annotations<'a>(inv: &'a Inventory, all: &ByName<'a>) -> Option<ByName<'a>> {
    // Java annotation types are no target of calls or signatures, so only
    // annotation lookups see them.
    let mut annotated = None;
    for f in &inv.files {
        for s in f.symbols.iter().filter(|s| s.kind == "annotation") {
            annotated
                .get_or_insert_with(|| all.clone())
                .entry(s.name.as_str())
                .or_insert_with(Vec::new)
                .push(s);
        }
    }
    annotated
}

pub(super) fn enum_owners(f: &File) -> HashSet<&str> {
    // Java enum constants are implicitly static final. Include both
    // ordinary fields and the classes that own constant-specific bodies.
    let mut enums: HashSet<&str> = HashSet::new();
    if f.language == "Java" {
        enums.extend(
            f.symbols
                .iter()
                .filter(|s| s.kind == "enum")
                .map(|s| s.id.as_str()),
        );
    }
    enums
}
