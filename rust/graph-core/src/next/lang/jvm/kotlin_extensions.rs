use super::*;

pub(super) fn receiver(s: &Symbol) -> Option<&str> {
    if s.language != "Kotlin" || s.kind != "function" {
        return None;
    }
    let head = s
        .signature
        .split('(')
        .next()?
        .trim()
        .strip_suffix(&s.name)?
        .strip_suffix('.')?;
    Some(
        head.split_whitespace()
            .next_back()?
            .trim_end_matches('?')
            .rsplit('.')
            .next()?,
    )
}
impl<'a> Calls<'a> {
    pub(super) fn kotlin_extension(
        &self,
        from: &Symbol,
        name: &str,
        ty: Option<&str>,
    ) -> Option<&'a Symbol> {
        let mut types = HashSet::new();
        if let Some(ty) = ty {
            let ty = hierarchy::last_segment(ty);
            types.insert(ty);
            for s in self.named(ty).filter(|s| is_type(s)) {
                if let Some((_, bases)) = s.signature.rsplit_once(':') {
                    for base in bases.split(',') {
                        types.insert(
                            base.trim()
                                .split(['(', '<', ' '])
                                .next()?
                                .rsplit('.')
                                .next()?,
                        );
                    }
                }
            }
        }
        let mut matches = self.named(name).filter(|s| {
            s.id != from.id && receiver(s).is_some_and(|r| types.is_empty() || types.contains(r))
        });
        match (matches.next(), matches.next()) {
            (Some(s), None) => Some(s),
            _ => None,
        }
    }
    /// The type a Kotlin call `fn(...)` or `Owner.fn(...)` produces: the
    /// declared return type of the one function it can reach from the
    /// declaration in `context` (a method of `Owner`, or of `context` or a
    /// top-level function when unqualified). Overloads, a missing or generic
    /// return type, or no target leave it unknown: an empty string. Every
    /// Kotlin binding typed from a call, local or property, goes through
    /// here.
    pub(in crate::edges::full_calls::receivers) fn kotlin_call_type(
        &self,
        idx: &Index<'_>,
        file: &str,
        context: &str,
        receiver: Option<&str>,
        name: &str,
    ) -> String {
        // A Kotlin function, or a Java method Kotlin calls as one.
        let callable = |s: &&Symbol| {
            matches!(s.language.as_str(), "Kotlin" | "Java")
                && matches!(s.kind.as_str(), "function" | "method")
        };
        // Unqualified, the nearest of the context class and its ancestors
        // that declares the name decides; top-level functions come last.
        let candidates: Vec<&Symbol> = match receiver {
            // A resolved declaration (see below) names its owner by id.
            Some(owner) if owner.contains(':') => self
                .named(name)
                .filter(callable)
                .filter(|s| s.container_id == owner)
                .collect(),
            Some(owner) => self
                .named(name)
                .filter(callable)
                .filter(|s| {
                    s.qualified_name
                        .rsplit_once('.')
                        .is_some_and(|(o, _)| o.rsplit('.').next() == Some(owner))
                })
                .collect(),
            None => {
                let mut level = Vec::new();
                let mut owner = context;
                for _ in 0..32 {
                    if owner.is_empty() {
                        break;
                    }
                    level = self
                        .named(name)
                        .filter(callable)
                        .filter(|s| s.container_id == owner)
                        .collect();
                    if !level.is_empty() {
                        break;
                    }
                    let Some(parent) = idx.parent.get(owner) else {
                        break;
                    };
                    owner = parent;
                }
                if level.is_empty() {
                    // Top-level functions as Kotlin sees them from `file`:
                    // imported by name, else its own package, else a star
                    // import. Same-named functions elsewhere are not
                    // overloads of the visible one.
                    let visible = |s: &Symbol| {
                        let package = self.type_imports.namespace(&s.file_path, 0);
                        self.type_imports.kotlin_visibility(file, package, name)
                    };
                    // A function the syntax tree declares in a block is
                    // local to it, never top-level (see `kotlin::shadows`).
                    let local = |s: &Symbol| {
                        self.kotlin_facts(idx, s).is_some_and(|(facts, at)| {
                            facts.bindings.iter().any(|b| {
                                b.kind == crate::syntax::kotlin_members::Kind::LocalFunction
                                    && b.name == s.name
                                    && b.at <= at
                                    && at < b.scope.0
                            })
                        })
                    };
                    let top: Vec<_> = self
                        .named(name)
                        .filter(callable)
                        .filter(|s| !s.qualified_name.contains('.') && !local(s))
                        .filter_map(|s| visible(s).map(|v| (v, s)))
                        .collect();
                    let best = top.iter().map(|(v, _)| *v).min();
                    level = top
                        .into_iter()
                        .filter(|(v, _)| Some(*v) == best)
                        .map(|(_, s)| s)
                        .collect();
                }
                level
            }
        };
        let mut candidates = candidates.into_iter();
        let (Some(function), None) = (candidates.next(), candidates.next()) else {
            return String::new();
        };
        let declared = signature::parts(function).1.trim();
        let base = declared
            .trim_end_matches('?')
            .split('<')
            .next()
            .unwrap_or("")
            .trim();
        // A qualified return type names its declaration from the factory.
        if base.contains('.') {
            return self.kotlin_qualified_type(function, base);
        }
        if !base.starts_with(char::is_uppercase)
            || !base.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return String::new();
        }
        // The return type is read where the factory is declared, once,
        // through the type parameters its syntax node sees: one of its own
        // is no type, one of an enclosing class gives its bound (or unknown),
        // and any other name resolves through the factory's own file and
        // imports. Without a tree a generic declaration leaves it unknown.
        // The result is the declaration's id, so the caller never looks the
        // name up again in its own scope.
        let base = match self.kotlin_facts(idx, function) {
            Some((facts, at)) => {
                let owner = format!("fun {}", function.name);
                let own = crate::syntax::kotlin_members::declaration(
                    &facts.members,
                    |m| m.function_decl && m.owner == owner,
                    function.source_start_byte,
                    at,
                )
                .is_some_and(|decl| {
                    facts
                        .members
                        .iter()
                        .any(|m| m.type_parameter && m.class == decl.binding && m.name == base)
                });
                if own {
                    return String::new();
                }
                self.kotlin_declared_type(idx, function, base, at)
            }
            None => {
                let class = self.symbol_by_id(&function.container_id);
                if function.signature.contains('<')
                    || class.is_some_and(|c| c.signature.contains('<'))
                {
                    return String::new();
                }
                self.nearest(idx, function, base, None)
                    .map(|ty| ty.id.clone())
                    .unwrap_or_default()
            }
        };
        base
    }

    /// A Kotlin type spelled at byte `at` of the file declaring `decl`, read
    /// in that place's scope, as its declaration's id: a type parameter
    /// visible there gives its bound (or unknown), a qualified name its own
    /// declaration, and any other name the type it resolves to from `decl`.
    /// Empty when unknown. A factory's and a local function's declared
    /// return types both go through here.
    pub(in crate::edges::full_calls::receivers) fn kotlin_declared_type(
        &self,
        idx: &Index<'_>,
        decl: &Symbol,
        name: &str,
        at: usize,
    ) -> String {
        let bound = self.kotlin_facts(idx, decl).and_then(|(facts, _)| {
            crate::syntax::kotlin_members::type_parameters_at(&facts.members, at).remove(name)
        });
        let name = match bound {
            Some(bound) if bound.is_empty() => return String::new(),
            Some(bound) => bound,
            None => name.to_owned(),
        };
        if name.contains('.') {
            return self.kotlin_qualified_type(decl, &name);
        }
        self.nearest(idx, decl, &name, None)
            .map(|ty| ty.id.clone())
            .unwrap_or_default()
    }

    /// The id of the one type a qualified Kotlin spelling names where
    /// `from` is declared, as `b.Other` or `Outer.Inner`, resolved by
    /// Kotlin's visibility order (`TypeImports::kotlin_type`); empty, so
    /// unknown, when nothing or several match.
    pub(in crate::edges::full_calls::receivers) fn kotlin_qualified_type(
        &self,
        from: &Symbol,
        spelling: &str,
    ) -> String {
        let spelling = spelling.split_whitespace().collect::<String>();
        let file = if from.file_path == self.source.path {
            Some(self.source)
        } else {
            self.modules.file(&from.file_path)
        };
        file.and_then(|f| self.kotlin_scoped_type(f, from, &spelling))
            .flatten()
            .map(|ty| ty.id.clone())
            .unwrap_or_default()
    }

    /// Look for a nested type of the current class first, then search the
    /// enclosing declarations, imports and package with `kotlin_type`.
    /// `Some(Some(ty))` selects a declaration, `Some(None)` blocks fallback
    /// for an ambiguous or external type, and `None` leaves lookup open.
    pub(in crate::edges::full_calls::receivers) fn kotlin_scoped_type(
        &self,
        file: &File,
        from: &Symbol,
        spelling: &str,
    ) -> Option<Option<&'a Symbol>> {
        let short = spelling.rsplit('.').next().unwrap_or_default();
        let candidates = self.named(short).filter(|s| is_type(s));
        // A class body, and so each member, sees the class's nested types
        // first; the class then resolves the rest, from the declarations
        // enclosing it outward.
        let class = if is_type(from) {
            Some(from)
        } else {
            self.symbol_by_id(&from.container_id).filter(|c| is_type(c))
        };
        if let Some(own) = class
            .and_then(|c| self.type_imports.type_path(&c.id))
            .map(|path| format!("{path}.{spelling}"))
        {
            let mut nested = candidates
                .clone()
                .filter(|s| self.type_imports.type_path(&s.id) == Some(own.as_str()));
            if let (Some(ty), None) = (nested.next(), nested.next()) {
                return Some(Some(ty));
            }
        }
        self.type_imports
            .kotlin_type(file, class.unwrap_or(from), spelling, candidates)
    }

    /// A symbol by its id.
    fn symbol_by_id(&self, id: &str) -> Option<&'a Symbol> {
        let qualified = id.rsplit(':').next()?;
        let short = qualified.rsplit('.').next()?;
        self.named(short).find(|s| s.id == id)
    }

    /// The syntax-tree facts of the file declaring `s`, and the byte where
    /// its declaration sits (see `kotlin_members::anchor`).
    pub(in crate::edges::full_calls::receivers) fn kotlin_facts(
        &self,
        idx: &Index<'_>,
        s: &Symbol,
    ) -> Option<(std::sync::Arc<crate::syntax::kotlin_members::Facts>, usize)> {
        if s.language != "Kotlin" {
            return None;
        }
        let file = if s.file_path == self.source.path {
            self.source
        } else {
            self.modules.file(&s.file_path)?
        };
        let facts = idx.kotlin_facts(file)?;
        let at = crate::syntax::kotlin_members::anchor(
            &file.content,
            s.source_start_byte,
            s.source_end_byte,
            &s.name,
        );
        Some((facts, at))
    }

    /// The type parameters visible where `from` is declared, innermost first
    /// (see `kotlin_members::type_parameters_at`), read from the syntax tree;
    /// `None` without one. Every Kotlin type name a binding is resolved by
    /// goes through these before any declaration of that name.
    pub(in crate::edges::full_calls::receivers) fn kotlin_scope_type_parameters(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
    ) -> Option<HashMap<String, String>> {
        let (facts, at) = self.kotlin_facts(idx, from)?;
        Some(crate::syntax::kotlin_members::type_parameters_at(
            &facts.members,
            at,
        ))
    }

    /// Record the type-named properties the class `owner` declares, read
    /// from its syntax tree, in `vars.properties`: each typed under the
    /// fail-safe rule where it is declared, where a type parameter gives its
    /// bound or unknown. An ancestor's private members are not inherited.
    /// False when the class has no tree.
    pub(super) fn kotlin_tree_properties(
        &self,
        idx: &Index<'_>,
        owner: &str,
        ancestor: bool,
        vars: &mut Variables,
    ) -> bool {
        let Some(class) = self.symbol_by_id(owner) else {
            return false;
        };
        let Some((facts, at)) = self.kotlin_facts(idx, class) else {
            return false;
        };
        let all = &facts.members;
        let Some(decl) = crate::syntax::kotlin_members::declaration(
            all,
            |m| m.class_decl && m.name == class.name,
            class.source_start_byte,
            at,
        ) else {
            return false;
        };
        for m in all.iter().filter(|m| {
            m.property
                && m.class == decl.binding
                && m.name.starts_with(char::is_uppercase)
                && !(ancestor && m.private)
        }) {
            let ty = crate::syntax::kotlin_members::resolved_type(all, m, &|r, n| {
                self.kotlin_call_type(idx, &class.file_path, owner, r, n)
            });
            let scope = crate::syntax::kotlin_members::type_parameters_at(all, m.range.0);
            let ty = scope.get(&ty).cloned().unwrap_or(ty);
            // A qualified type names its declaration from the declaring class.
            let ty = if ty.contains('.') && !ty.contains(':') {
                self.kotlin_qualified_type(class, &ty)
            } else {
                ty
            };
            vars.properties
                .entry(m.name.clone())
                .or_insert((ty, Source::Property));
        }
        true
    }

    /// The type parameters visible in a Kotlin class's body (its own, then
    /// those of the declarations around it that it sees), read from the
    /// syntax tree; `None` without one.
    pub(in crate::edges::full_calls::receivers) fn kotlin_class_type_parameters(
        &self,
        idx: &Index<'_>,
        class: &Symbol,
    ) -> Option<HashMap<String, String>> {
        let (facts, at) = self.kotlin_facts(idx, class)?;
        let decl = crate::syntax::kotlin_members::declaration(
            &facts.members,
            |m| m.class_decl && m.name == class.name,
            class.source_start_byte,
            at,
        )?;
        Some(crate::syntax::kotlin_members::type_parameters_at(
            &facts.members,
            decl.range.0,
        ))
    }
}

impl Calls<'_> {
    pub(in crate::edges::full_calls::receivers) fn kotlin_cast_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some((facts, _)) = self.kotlin_facts(idx, from) else {
            return;
        };
        let first = facts.casts.partition_point(|site| site.at < offset);
        for site in facts.casts[first..]
            .iter()
            .take_while(|site| site.at < offset + block.len())
        {
            if !block
                .get(site.at - offset..)
                .is_some_and(|s| s.starts_with(&site.method))
            {
                continue;
            }
            let Some(Some(ty)) = self.kotlin_scoped_type(self.source, from, &site.ty) else {
                continue;
            };
            let mut direct = self
                .named(&site.method)
                .filter(|s| s.kind == "method" && s.container_id == ty.id);
            let (Some(target), None) = (direct.next(), direct.next()) else {
                continue;
            };
            if target.id == from.id {
                continue;
            }
            let mut r = resolved_call(
                from,
                target,
                0.86,
                "method declared on the Kotlin cast type",
                scope(from, target),
                "type_inferred",
            );
            evidence(&mut r, from, "call_site", &site.method);
            if let Some(output) = self.sites {
                output.record_offsets(&r, &site.method, 0, std::iter::once(site.at));
            }
            emit(r);
        }
    }
}
