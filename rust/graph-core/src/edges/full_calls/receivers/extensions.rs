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
/// For each name a Kotlin body declares as a local function, how many of
/// the body's receiver-less calls of that name can see such a function and
/// how many calls there are. A local function is visible from its
/// declaration to the end of its enclosing block, at any depth (an `if`
/// block or a lambda), unless that block is a class, object or interface
/// body, where it is a member. Linear in the body apart from a binary search
/// per call.
pub(in crate::edges::full_calls) fn local_function_calls(
    block: &str,
) -> HashMap<String, (usize, usize)> {
    let masked = resolver::masked(block);
    let text = masked.as_bytes();
    let declarations: Vec<(usize, String)> = re!(r"\bfun\s+(?:<[^>]*>\s*)?([A-Za-z_]\w*)\s*\(")
        .captures_iter(&masked)
        .map(|c| (c.get(0).unwrap().start(), c[1].to_owned()))
        .collect();
    // The function's own header has no enclosing brace and is skipped below.
    if declarations.is_empty() {
        return HashMap::new();
    }
    // Innermost open brace at each declaration, and every brace's close.
    let (mut stack, mut close) = (Vec::new(), HashMap::new());
    let mut enclosing = Vec::with_capacity(declarations.len());
    let mut next = declarations.iter().peekable();
    for (i, &c) in text.iter().enumerate() {
        while next.peek().is_some_and(|d| d.0 == i) {
            enclosing.push(stack.last().copied());
            next.next();
        }
        match c {
            b'{' => stack.push(i),
            b'}' => {
                if let Some(open) = stack.pop() {
                    close.insert(open, i);
                }
            }
            _ => {}
        }
    }
    // A class, object or interface body: only the tokens on the brace's own
    // line decide, and `X::class` is a class literal. Checked once per brace.
    let mut member_body: HashMap<usize, bool> = HashMap::new();
    let mut scopes: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    for ((at, name), open) in declarations.iter().zip(enclosing) {
        let Some(open) = open else {
            continue;
        };
        let member = *member_body.entry(open).or_insert_with(|| {
            let head = &masked[..open];
            let line = &head[head.rfind('\n').map_or(0, |i| i + 1)..];
            re!(r"(?:^|[^:\w])(?:class|object|interface)\b").is_match(line)
        });
        if member {
            continue;
        }
        let end = close.get(&open).copied().unwrap_or(text.len());
        scopes.entry(name.as_str()).or_default().push((*at, end));
    }
    // Merge each name's ranges into sorted, disjoint intervals.
    for ranges in scopes.values_mut() {
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
        for &(start, end) in ranges.iter() {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        *ranges = merged;
    }
    let mut out = HashMap::new();
    for name in re!(r"([A-Za-z_]\w*)\s*\(")
        .captures_iter(&masked)
        .map(|c| c.get(1).unwrap())
    {
        // A receiver-less call: not a member access or part of a longer name.
        let before = masked[..name.start()].chars().next_back();
        if before.is_some_and(|c| c == '.' || c == '$' || c.is_alphanumeric() || c == '_') {
            continue;
        }
        let Some(ranges) = scopes.get(name.as_str()) else {
            continue;
        };
        if masked[..name.start()].trim_end().ends_with("fun") {
            continue;
        }
        let at = name.start();
        let index = ranges.partition_point(|r| r.0 <= at);
        let seen = index > 0 && at < ranges[index - 1].1;
        let entry = out.entry(name.as_str().to_owned()).or_insert((0, 0));
        entry.1 += 1;
        if seen {
            entry.0 += 1;
        }
    }
    out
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
        context: &str,
        receiver: Option<&str>,
        name: &str,
    ) -> String {
        let callable = |s: &&Symbol| {
            s.language == "Kotlin" && matches!(s.kind.as_str(), "function" | "method")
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
                    level = self
                        .named(name)
                        .filter(callable)
                        .filter(|s| !s.qualified_name.contains('.'))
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
        let base = base.rsplit('.').next().unwrap_or("");
        if !base.starts_with(char::is_uppercase)
            || !base.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return String::new();
        }
        // A generic function's own type parameter is no type.
        let generic = re!(r"\bfun\s*<([^>]*)>")
            .captures(&function.signature)
            .is_some_and(|c| {
                c[1].split(',')
                    .any(|p| p.trim().split([':', ' ']).next() == Some(base))
            });
        if generic {
            return String::new();
        }
        // The return type is read where the factory is declared, once: a
        // type parameter of its class is that parameter (its bound, or
        // unknown), and any other name resolves through the factory's own
        // file and imports. The result is the declaration's id, so the
        // caller never looks the name up again in its own scope.
        let class = function
            .qualified_name
            .rsplit_once('.')
            .and_then(|(owner, _)| {
                self.named(owner.rsplit('.').next().unwrap())
                    .find(|s| s.id == function.container_id)
            });
        // Its class's type parameters come from the class's syntax tree.
        // Without a tree, a generic class leaves the name unknown.
        let base = match class.map(|c| (c, self.kotlin_class_type_parameters(idx, c))) {
            Some((_, Some(parameters))) => match parameters.get(base) {
                Some(bound) if bound.is_empty() => return String::new(),
                Some(bound) => bound.clone(),
                None => base.to_owned(),
            },
            Some((c, None)) if c.signature.contains('<') => return String::new(),
            _ => base.to_owned(),
        };
        self.nearest(idx, function, &base, None)
            .map(|ty| ty.id.clone())
            .unwrap_or_default()
    }

    /// The indexed class a Kotlin extension's type-parameter receiver is
    /// bounded by, as in `fun <T : Bound> T.f()`.
    pub(in crate::edges::full_calls) fn kotlin_receiver_bound_class(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
    ) -> Option<&'a Symbol> {
        let ty = receiver(from)?;
        let bound = self
            .kotlin_scope_type_parameters(idx, from)?
            .get(ty)?
            .clone();
        (!bound.is_empty())
            .then(|| self.named(&bound).find(|s| is_type(s)))
            .flatten()
    }

    /// A method `name` of the bound class that a receiver-less call in the
    /// extension can reach: declared on it (or inherited) and not private,
    /// as its syntax tree records.
    pub(in crate::edges::full_calls) fn kotlin_accessible_method<'i>(
        &self,
        idx: &Index<'i>,
        class: &Symbol,
        name: &str,
    ) -> Option<&'i Symbol> {
        let (method, _) = idx.lookup(&class.id, name)?;
        let private = self
            .modules
            .file(&method.file_path)
            .and_then(|f| idx.kotlin_members(f))
            .is_some_and(|all| {
                all.iter().any(|m| {
                    m.function_decl
                        && m.private
                        && m.owner == format!("fun {name}")
                        && (m.binding == method.source_start_byte
                            || m.lines.0 <= method.start_line && method.start_line <= m.lines.1)
                })
            });
        (!private).then_some(method)
    }

    /// A symbol by its id.
    fn symbol_by_id(&self, id: &str) -> Option<&'a Symbol> {
        let qualified = id.rsplit(':').next()?;
        let short = qualified.rsplit('.').next()?;
        self.named(short).find(|s| s.id == id)
    }

    /// The type parameters visible where `from` is declared, innermost first
    /// (see `kotlin_members::scope_type_parameters`), read from the syntax
    /// tree; `None` without one. Every Kotlin type name a binding is
    /// resolved by goes through these before any declaration of that name.
    pub(super) fn kotlin_scope_type_parameters(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
    ) -> Option<HashMap<String, String>> {
        let members = idx.kotlin_members(self.modules.file(&from.file_path)?)?;
        let class = self.symbol_by_id(&from.container_id);
        Some(crate::syntax::kotlin_members::scope_type_parameters(
            &members,
            matches!(from.kind.as_str(), "function" | "method").then(|| {
                (
                    from.name.as_str(),
                    (from.start_line, from.end_line),
                    from.source_start_byte,
                )
            }),
            class.map(|c| {
                (
                    c.name.as_str(),
                    (c.start_line, c.end_line),
                    c.source_start_byte,
                )
            }),
        ))
    }

    /// Record the type-named properties the class `owner` declares, read
    /// from its syntax tree, in `vars.properties`: each typed under the
    /// fail-safe rule in the class's own scope, where a type parameter gives
    /// its bound or unknown. An ancestor's private members are not inherited.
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
        let Some(all) = self
            .modules
            .file(&class.file_path)
            .and_then(|f| idx.kotlin_members(f))
        else {
            return false;
        };
        let lines = (class.start_line, class.end_line);
        let Some(decl) = crate::syntax::kotlin_members::declaration(
            &all,
            |m| m.class_decl && m.name == class.name,
            lines,
            class.source_start_byte,
        ) else {
            return false;
        };
        let scope = crate::syntax::kotlin_members::scope_type_parameters(
            &all,
            None,
            Some((&class.name, lines, class.source_start_byte)),
        );
        for m in all.iter().filter(|m| {
            m.property
                && m.class == decl.binding
                && m.name.starts_with(char::is_uppercase)
                && !(ancestor && m.private)
        }) {
            let ty = crate::syntax::kotlin_members::resolved_type(&all, m, &|r, n| {
                self.kotlin_call_type(idx, owner, r, n)
            });
            let ty = scope.get(&ty).cloned().unwrap_or(ty);
            vars.properties
                .entry(m.name.clone())
                .or_insert((ty, Source::Property));
        }
        true
    }

    /// A Kotlin class's type parameters with their bounds (empty when it
    /// declares none), read from the class's syntax tree; `None` without one.
    pub(super) fn kotlin_class_type_parameters(
        &self,
        idx: &Index<'_>,
        class: &Symbol,
    ) -> Option<HashMap<String, String>> {
        let members = idx.kotlin_members(self.modules.file(&class.file_path)?)?;
        Some(crate::syntax::kotlin_members::type_parameters(
            &members,
            &class.name,
            (class.start_line, class.end_line),
            class.source_start_byte,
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
                let bound_class = self.kotlin_receiver_bound_class(idx, from);
                let parameter = self
                    .kotlin_scope_type_parameters(idx, from)
                    .is_some_and(|scope| scope.contains_key(ty));
                let class = if parameter {
                    bound_class
                } else {
                    self.named(ty).find(|s| is_type(s))
                };
                if let Some(t) = class {
                    owner = &t.id
                }
                // Computed once: a visible local function of a name is what a
                // receiver-less call of it reaches in Kotlin.
                let local = local_function_calls(block);
                for name in resolver::scan_names(block, false, false, false).into_keys() {
                    // A bounded type-parameter receiver is known exactly: its
                    // bound decides before a same-named free target does.
                    let bounded = bound_class
                        .is_some_and(|c| self.kotlin_accessible_method(idx, c, name).is_some())
                        && !local.get(name).is_some_and(|&(seen, all)| seen == all);
                    if name == from.name
                        || (!bounded && !self.targets(Some(from), name, false).is_empty())
                    {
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
                let members = named
                    .then(|| {
                        self.modules
                            .file(&field.file_path)
                            .and_then(|f| idx.kotlin_members(f))
                    })
                    .flatten();
                let declarer = field
                    .qualified_name
                    .rsplit_once('.')
                    .map_or("", |(owner, _)| owner.rsplit('.').next().unwrap());
                let member = members.as_deref().and_then(|all| {
                    crate::syntax::kotlin_members::find(
                        all,
                        declarer,
                        &field.name,
                        (field.start_line, field.end_line),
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
                                self.kotlin_call_type(idx, &field.container_id, r, n)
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
            if calls
                .iter()
                .any(|a| a.resolved && a.receiver == &c[2] && a.method == &c[3])
            {
                continue;
            }
            let owner = if matches!(&c[1], "this" | "base") {
                from.container_id.as_str()
            } else {
                let Some((ty, _)) = vars.methods.get(&c[1]) else {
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
            if to.id == from.id || !resolved.insert((c[2].to_owned(), c[3].to_owned())) {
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
