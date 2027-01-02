use super::*;
#[path = "../../../lang/jvm/kotlin_extensions.rs"]
mod kotlin_extensions;
use kotlin_extensions::receiver;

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
    fn kotlin_receiver_bound(&self, idx: &Index<'_>, from: &Symbol, ty: &str) -> Option<String> {
        self.kotlin_scope_type_parameters(idx, from)?.remove(ty)
    }

    pub(in crate::edges::full_calls) fn kotlin_local_superclass(
        &self,
        owner: &Symbol,
        spelling: &str,
    ) -> Option<&'a Symbol> {
        if owner.language != "Kotlin"
            || owner.kind != "class"
            || owner.file_path != self.source.path
        {
            return None;
        }
        self.type_imports
            .kotlin_type(
                self.source,
                owner,
                spelling,
                self.named(hierarchy::last_segment(spelling))
                    .filter(|s| is_type(s)),
            )?
            .filter(|s| s.kind == "class" && s.file_path == owner.file_path)
    }

    // A top-level extension has no container. Resolve its receiver with
    // the same type-parameter and import scope as explicit receivers.
    pub(in crate::edges::full_calls) fn kotlin_implicit_owner(
        &self,
        from: &Symbol,
    ) -> Option<Option<&'a Symbol>> {
        let ty = receiver(from)?;
        let bound = self
            .hierarchy
            .and_then(|idx| self.kotlin_receiver_bound(idx, from, ty));
        let spelling = bound.as_deref().unwrap_or(ty);
        Some(
            self.kotlin_scoped_type(self.source, from, spelling)
                .flatten(),
        )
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
                let class = match self.kotlin_receiver_bound(idx, from, ty) {
                    Some(bound) if bound.is_empty() => None,
                    Some(bound) => self.named(&bound).find(|s| is_type(s)),
                    None => self.named(ty).find(|s| is_type(s)),
                };
                if let Some(t) = class {
                    owner = &t.id
                }
                for name in resolver::scan_names(block, false, "Kotlin", false).into_keys() {
                    if name == from.name || !self.targets(Some(from), name, false).is_empty() {
                        continue;
                    }
                    // For selected bare names the direct pass already checked
                    // receiver visibility, overloads and unresolved bases.
                    let scoped =
                        crate::next::use_family("Kotlin") && resolver::formerly_filtered(name);
                    let (to, why) = if let Some((m, _)) =
                        (!scoped).then(|| idx.lookup(owner, name)).flatten()
                    {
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
                        let Some(group) = group.get(1) else {
                            continue;
                        };
                        let types = group.as_str().split(',').map(str::trim).collect::<Vec<_>>();
                        if types.len() == params.len() {
                            signatures.insert(types);
                        }
                    }
                }
                if signatures.len() == 1 {
                    for (n, t) in params.into_iter().zip(signatures.into_iter().flatten()) {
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
                    .map_or("", |(owner, _)| {
                        owner.rsplit('.').next().unwrap_or_default()
                    });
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
