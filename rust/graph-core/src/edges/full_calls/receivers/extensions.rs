use super::*;
fn receiver(s: &Symbol) -> Option<&str> {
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
pub(super) fn field_type(s: &Symbol) -> Option<&str> {
    let ty = s
        .signature
        .strip_prefix(&s.name)?
        .trim()
        .trim_start_matches(['&', '*', ' '])
        .split(['?', '<', ' ', '['])
        .next()?;
    (!ty.is_empty()).then_some(ty)
}
impl<'a> Calls<'a> {
    fn kotlin_extension(&self, from: &Symbol, name: &str, ty: Option<&str>) -> Option<&'a Symbol> {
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
    pub(super) fn kotlin_call_type(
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
    pub(super) fn kotlin_declared_type(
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
    pub(super) fn kotlin_qualified_type(&self, from: &Symbol, spelling: &str) -> String {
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
    pub(super) fn kotlin_scoped_type(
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
    pub(super) fn kotlin_facts(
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
    pub(super) fn kotlin_scope_type_parameters(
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
    fn kotlin_tree_properties(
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
    pub(super) fn kotlin_class_type_parameters(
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

    /// The type a receiver's recorded type names: a resolved declaration id
    /// from `kotlin_call_type`, or a name resolved from `origin`.
    pub(super) fn receiver_owner(
        &self,
        idx: &Index<'_>,
        origin: &Symbol,
        ty: &str,
        method: Option<&str>,
    ) -> Option<&'a Symbol> {
        // Only Kotlin records declaration ids, and only an id that names a
        // symbol is one: C++ spells `ns::Foo` with colons too.
        if origin.language == "Kotlin" && ty.contains(':') {
            let qualified = ty.rsplit(':').next().unwrap_or_default();
            let short = qualified.rsplit('.').next().unwrap_or_default();
            if let Some(owner) = self.named(short).find(|s| s.id == ty) {
                return Some(owner);
            }
        }
        // A Rust let binding records the id of the type the syntax tree
        // resolved; a Rust type name never holds a colon. The id is never
        // looked up again by name.
        if origin.language == "Rust" && ty.contains(':') {
            // `...:kind:Name`, with a `#sig:` suffix when the file declares
            // the name twice.
            let named = ty.find("#sig:").map_or(ty, |end| &ty[..end]);
            let short = named.rsplit([':', '.']).next().unwrap_or_default();
            return self.named(short).find(|s| s.id == ty);
        }
        self.nearest(idx, origin, ty, method)
    }

    pub(super) fn typed_members(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        vars: &mut Variables,
        emit: &mut dyn FnMut(Relation),
    ) {
        let kotlin = from.language == "Kotlin";
        let mut owner = from.container_id.as_str();
        if kotlin {
            if let Some(ty) = receiver(from) {
                // `fun <T : Bound> T.f()`: the receiver is the type parameter,
                // known exactly only when its bound is an indexed class.
                let class = match self
                    .kotlin_scope_type_parameters(idx, from)
                    .and_then(|scope| scope.get(ty).cloned())
                {
                    Some(bound) if bound.is_empty() => None,
                    Some(bound) => self.named(&bound).find(|s| is_type(s)),
                    None => self.named(ty).find(|s| is_type(s)),
                };
                if let Some(t) = class {
                    owner = &t.id
                }
                for name in resolver::scan_names(block, false, false, false).into_keys() {
                    if name == from.name || !self.targets(Some(from), name, false).is_empty() {
                        continue;
                    }
                    let (to, why) = if let Some((m, _)) = idx.lookup(owner, name) {
                        (m,"receiver-less call in extension function resolved to a method of the extension receiver type")
                    } else if let Some(s) = self.kotlin_extension(from, name, Some(ty)) {
                        (s,"receiver-less call in extension function resolved to a Kotlin extension function on the receiver type")
                    } else {
                        continue;
                    };
                    let mut r = resolved_call(from, to, 0.8, why, scope(from, to), "type_inferred");
                    evidence(&mut r, from, "call_site", name);
                    emit(r);
                }
            }
            for c in re!(r"\b(?:var|val)\s+(\w+)\s*:\s*([A-Z]\w*)").captures_iter(block) {
                vars.methods
                    .entry(c[1].into())
                    .or_insert((c[2].into(), Source::Local));
            }
            // Match the trailing lambda's explicit parameters to a unique
            // callback signature with that arity, including overloaded methods.
            for c in re!(r"\b(\w+)\s*(?:\([^()]*\))?\s*\{\s*([\w, \t:]+)\s*->").captures_iter(block)
            {
                let params = c[2].split(',').map(str::trim).collect::<Vec<_>>();
                let mut signatures = HashSet::new();
                for s in self
                    .named(&c[1])
                    .filter(|s| owner.is_empty() || s.container_id == owner)
                {
                    if let Some(group) = re!(r"\(([^()]*)\)\s*->").captures(&s.signature) {
                        let types = group
                            .get(1)
                            .unwrap()
                            .as_str()
                            .split(',')
                            .map(str::trim)
                            .collect::<Vec<_>>();
                        if types.len() == params.len() {
                            signatures.insert(types);
                        }
                    }
                }
                if signatures.len() == 1 {
                    for (n, t) in params
                        .into_iter()
                        .zip(signatures.into_iter().next().unwrap())
                    {
                        vars.methods
                            .entry(n.into())
                            .or_insert((t.into(), Source::Local));
                    }
                }
            }
        }
        let mut source = None;
        let declaring = owner;
        // Owners whose properties came from the syntax tree.
        let mut from_tree = HashSet::new();
        for _ in 0..32 {
            if kotlin && self.kotlin_tree_properties(idx, owner, owner != declaring, vars) {
                from_tree.insert(owner);
            }
            for field in idx.fields.get(owner).into_iter().flat_map(|f| f.values()) {
                let ty = field_type(field).map(str::to_owned).or_else(|| {
                    if !kotlin || field.file_path != from.file_path {
                        return None;
                    }
                    let text =
                        source.get_or_insert_with(|| String::from_utf8_lossy(&self.source.content));
                    let line = text.lines().nth(field.start_line.saturating_sub(1))?;
                    if let Some(ctor) =
                        re!(r"=\s*(?:\w+\.)*([A-Z]\w*)\s*(?:<[^>]+>)?\s*\(").captures(line)
                    {
                        return Some(ctor[1].to_owned());
                    }
                    let factory = re!(r"=\s*\w+\s*\.\s*(\w+)\s*\(").captures(line)?;
                    let mut types = self
                        .named(&factory[1])
                        .flat_map(signature::returns)
                        .collect::<HashSet<_>>();
                    if types.len() == 1 {
                        types.drain().next()
                    } else {
                        None
                    }
                });
                // A Kotlin property whose name can spell a type is read from
                // the syntax tree: an ancestor's private member is not
                // inherited, and its type follows the fail-safe rule
                // (declared, constructed or referenced, else unknown).
                let named = kotlin && field.name.starts_with(char::is_uppercase);
                let facts = named
                    .then(|| {
                        self.modules
                            .file(&field.file_path)
                            .and_then(|f| idx.kotlin_facts(f))
                    })
                    .flatten();
                let members = facts.as_ref().map(|f| &f.members);
                let declarer = field
                    .qualified_name
                    .rsplit_once('.')
                    .map_or("", |(owner, _)| owner.rsplit('.').next().unwrap());
                let member = members.map(Vec::as_slice).and_then(|all| {
                    crate::syntax::kotlin_members::find(
                        all,
                        declarer,
                        &field.name,
                        (field.source_start_byte, field.source_end_byte),
                    )
                    .map(|m| (all, m))
                });
                let hidden = owner != declaring && member.is_some_and(|(_, m)| m.private);
                if named && !hidden && !from_tree.contains(owner) {
                    // Without a tree member (an unparsed file), the declared
                    // type on the symbol is all that is known.
                    let ty = member.map_or_else(
                        || field_type(field).unwrap_or_default().to_owned(),
                        |(all, m)| {
                            crate::syntax::kotlin_members::resolved_type(all, m, &|r, n| {
                                self.kotlin_call_type(
                                    idx,
                                    &field.file_path,
                                    &field.container_id,
                                    r,
                                    n,
                                )
                            })
                        },
                    );
                    vars.properties
                        .entry(field.name.clone())
                        .or_insert((ty, Source::Property));
                }
                if let Some(t) = ty.filter(|_| !hidden) {
                    vars.methods
                        .entry(field.name.clone())
                        .or_insert((t, Source::Property));
                }
            }
            let Some(parent) = idx.parent.get(owner) else {
                break;
            };
            owner = parent;
        }
    }

    pub(super) fn member_chains(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        vars: &Variables,
        calls: &mut [Site<'_>],
        emit: &mut dyn FnMut(Relation),
    ) {
        let kotlin = from.language == "Kotlin";
        if kotlin {
            for call in calls.iter_mut().filter(|c| !c.resolved) {
                let ty = vars.methods.get(call.receiver).map(|p| p.0.as_str());
                if matches!(call.receiver, "this" | "self" | "super")
                    || ty.is_none() && call.receiver.starts_with(char::is_uppercase)
                {
                    continue;
                }
                if let Some(to) = self.kotlin_extension(from, call.method, ty) {
                    let (score, reason, resolution) = if ty.is_some() {
                        (
                            0.78,
                            "call resolved to Kotlin extension function matching the receiver type",
                            "type_inferred",
                        )
                    } else {
                        (
                            0.68,
                            "call matched workspace-unique Kotlin extension function",
                            "name_only",
                        )
                    };
                    emit(call.call(from, to, score, reason, resolution));
                    call.resolved = true;
                }
            }
        }
        let mut resolved = HashSet::new();
        for c in re!(r"\b(\w+)\s*\??\.\s*(\w+)\s*\??\.\s*(\w+)\s*[({]").captures_iter(block) {
            let Some(site) = c.get(0) else { continue };
            // A bare C# call can refer to a different declaration from a
            // chain ending in the same pair of names, even in one block.
            if calls.iter().any(|a| {
                a.resolved
                    && a.receiver == &c[2]
                    && a.method == &c[3]
                    && (kotlin || a.arg_open == Some(site.end() - 1))
            }) {
                continue;
            }
            let owner = if matches!(&c[1], "this" | "base") {
                from.container_id.as_str()
            } else {
                // The root reads the same scoped binding as a direct call.
                let scoped = (!kotlin)
                    .then(|| vars.shadow_at(&c[1], site.start()))
                    .flatten();
                let Some(ty) = scoped
                    .map(|(ty, _)| ty)
                    .or_else(|| vars.methods.get(&c[1]).map(|(ty, _)| ty.as_str()))
                else {
                    continue;
                };
                let Some(owner) = self.nearest(idx, from, ty, None) else {
                    continue;
                };
                &owner.id
            };
            let Some(field) = idx.field_declaration(owner, &c[2]) else {
                continue;
            };
            let Some(ty) = field_type(field) else {
                continue;
            };
            let Some(to) = self
                .nearest(idx, field, ty, Some(&c[3]))
                .and_then(|o| idx.lookup(&o.id, &c[3]))
                .map(|p| p.0)
                .or_else(|| {
                    kotlin
                        .then(|| self.kotlin_extension(from, &c[3], Some(ty)))
                        .flatten()
                })
            else {
                continue;
            };
            let target = (!kotlin).then_some(to.id.as_str());
            if to.id == from.id || !resolved.insert((c[2].to_owned(), c[3].to_owned(), target)) {
                continue;
            }
            let why = if kotlin {
                "method call resolved via typed property of chained receiver"
            } else {
                "method call resolved via typed property chain receiver"
            };
            let mut r = resolved_call(from, to, 0.75, why, scope(from, to), "type_inferred");
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("{}.{}.{}", &c[1], &c[2], &c[3]),
            );
            emit(r);
        }
        if !kotlin {
            for call in calls.iter().filter(|c| !c.resolved) {
                let mut extensions = self
                    .named(call.method)
                    .filter(|s| s.kind == "method" && re!(r"\(\s*this\s+").is_match(&s.signature));
                if let (Some(s), None) = (extensions.next(), extensions.next()) {
                    if s.id != from.id {
                        emit(call.call(
                            from,
                            s,
                            0.7,
                            "method call resolved to the unique C# extension method",
                            "name_only",
                        ))
                    }
                }
            }
        }
    }
}
