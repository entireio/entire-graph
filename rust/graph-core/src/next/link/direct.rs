//! Ordered direct-call matching over the workspace and local indexes.
use super::*;

/// Direct recursion: the edge from the caller to itself, when a bare call
/// to its own name in its body can bind to nothing else. Each call scan
/// drops that name because a scanned block also holds the declaration
/// header; this asks again for the body alone. A call counts only below
/// the header, which ends where the syntax tree's body node starts (or,
/// where the source differs from the normalized signature, at the end of
/// the name token's line), so a header never counts;
/// only outside every declaration nested in the caller, whose calls are
/// its own; and only as a call, never as a callback argument or behind a
/// qualifier (`a::f`, `a->f`, `$a`, `\\f`). The caller must be the only
/// declaration of the name in `same_file`, and the scan must not have found
/// the name `shadowed` by an import, parameter or scope. Only a function of
/// C, Go, Python or Rust qualifies: none of them overloads a function, so
/// no same-named declaration of another file can take the call, whereas a
/// method, a C++ member defined out of line, or a function of a language
/// that overloads or redefines functions may bind elsewhere. Every other use of the name in the body (a
/// local binding such as `f := other`, an assignment, a value reference)
/// leaves the call undecided, so it gives no edge. `block` starts at byte `offset` of the file and
/// may be masked, keeping its byte positions.
pub(crate) fn recursion(
    from: &Symbol,
    same_file: &[&Symbol],
    shadowed: bool,
    file: &File,
    block: &str,
    offset: usize,
) -> Option<Relation> {
    let lang = from.language.as_str();
    let rules = bind::rules(lang);
    if from.kind != "function"
        || rules.recursion == bind::Recursion::Disabled
        // A header read as C can hold a C++ member defined out of line, or
        // a C++ overload declared without a body that the call takes.
        || rules.recursion == bind::Recursion::C && (from.qualified_name.contains("::") || from.file_path.ends_with(".h"))
        || shadowed
        || flows::params(from).contains(from.name.as_str())
        || !matches!(same_file, [only] if only.id == from.id)
    {
        return None;
    }
    let content = &file.content;
    let source = content.get(from.source_start_byte..from.source_end_byte.min(content.len()))?;
    // The signature is the header up to the body node of the syntax tree;
    // where the source starts with it verbatim, the body follows it, on the
    // same line or not. Otherwise the body starts at the end of the name
    // token's line: as many line breaks after the declaration's first byte
    // as the name lies below its first line, plus one.
    let header = if !from.signature.is_empty() && source.starts_with(from.signature.as_bytes()) {
        from.signature.len()
    } else {
        let below = from.name_line.checked_sub(from.start_line)? + 1;
        source
            .iter()
            .enumerate()
            .filter(|(_, &b)| b == b'\n')
            .nth(below - 1)?
            .0
            + 1
    };
    // A parameter named like the function, such as a C function pointer
    // `int f(int (*f)(int))` that the parameter list does not report,
    // shadows it: the name may appear in the header only once.
    let head = resolver::masked(&String::from_utf8_lossy(source.get(..header)?));
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80;
    let named = head
        .as_bytes()
        .split(|&b| !word(b))
        .filter(|w| *w == from.name.as_bytes())
        .count();
    if named > 1 {
        return None;
    }
    let body = (from.source_start_byte + header).checked_sub(offset)?;
    let text = block.get(body..)?;
    let mut tokens = scip::Tokens::default();
    resolver::scan_recursion(
        text,
        rules.script != Script::None,
        file.call_language(),
        &mut tokens,
    );
    // The spans of the declarations nested in the caller, merged and sorted
    // once, so each call is looked up rather than tested against every symbol.
    let mut spans: Vec<(usize, usize)> = file
        .symbols
        .iter()
        .filter(|s| {
            s.id != from.id
                && from.source_start_byte <= s.source_start_byte
                && s.source_end_byte <= from.source_end_byte
        })
        .map(|s| (s.source_start_byte, s.source_end_byte))
        .collect();
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let nested = |at: usize| {
        let i = merged.partition_point(|&(a, _)| a <= at);
        i > 0 && at < merged[i - 1].1
    };
    let qualified = |at: usize| {
        let before = text.as_bytes()[..at].trim_ascii_end();
        [b"::".as_slice(), b"->", b".", b"\\", b"$"]
            .iter()
            .any(|q| before.ends_with(q))
    };
    let name = from.name.as_bytes();
    // Every whole-word use of the name in the body outside strings and
    // comments: a caller may pass the block unmasked, so it is masked here,
    // keeping byte positions, as the call scan skips literals.
    let masked = resolver::masked(text);
    let bytes = masked.as_bytes();
    let uses: Vec<usize> = (0..bytes.len().saturating_sub(name.len() - 1))
        .filter(|&at| {
            bytes[at..].starts_with(name)
                && !bytes
                    .get(at.wrapping_sub(1))
                    .is_some_and(|&b| at > 0 && word(b))
                && !bytes.get(at + name.len()).is_some_and(|&b| word(b))
        })
        .collect();
    let mut calls = tokens.offsets(&from.name).to_vec();
    // A Rust call with explicit type arguments, `f::<T>(n)`, is a call the
    // generic scan does not read: the name, `::<`, balanced type arguments
    // without parentheses or a block, then `(`.
    if rules.recursion == bind::Recursion::Generic {
        bind::generic_sites(bytes, name, &uses, &mut calls);
    }
    let call_set: HashSet<usize> = calls.iter().copied().collect();
    if uses.iter().any(|at| !call_set.contains(at))
        || !calls
            .iter()
            .any(|&at| !tokens.callback(at) && !qualified(at) && !nested(offset + body + at))
    {
        return None;
    }
    let mut r = resolved_call(from, from, 0.92, RECURSIVE_REASON, "file", "exact");
    mark_recursive(&mut r, from);
    Some(r)
}

impl Calls<'_> {
    /// `recursion` for a bare call to `name` in this source file.
    pub(super) fn recursion(
        &self,
        from: Option<&Symbol>,
        name: &str,
        block: &str,
        offset: usize,
    ) -> Option<Relation> {
        let from = from.filter(|s| s.name == name)?;
        let rules = bind::rules(&from.language);
        // A Java method shadows a static import of its own name.
        let imported =
            self.bindings.contains_key(name) && !(rules.java_receivers && from.kind == "method");
        let shadowed = imported
            || self
                .py
                .as_ref()
                .is_some_and(|py| !py.generic_allowed(Some(from), name))
            // A Python module can rebind the function anywhere (`f = g`,
            // `f = deco(f)`); a name the file uses other than as a callee
            // is never decided.
            || rules.names == Names::Python && self.python_values().contains(name)
            // The JavaScript scopes do not record a local `const` that
            // shadows the function, so a JavaScript call is never decided.
            || js(&from.language);
        let same_file = self.file.get(name).map_or(&[][..], Vec::as_slice);
        recursion(from, same_file, shadowed, self.source, block, offset)
    }
}

impl Calls<'_> {
    pub(super) fn emit_fixed_calls(
        &self,
        select: bind::FixedCalls,
        from: &Symbol,
        name: &str,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) -> bool {
        let Some(group) = self
            .file
            .get(name)
            .filter(|g| g.len() > 1 && !self.bindings.contains_key(name))
        else {
            return false;
        };
        let Some(targets) = select(self.source, from, name, block, group) else {
            return false;
        };
        for (target, at) in targets {
            let mut edge = resolved_call(
                from,
                target,
                0.83,
                "same-class overload resolved from fixed arguments",
                "file",
                "type_inferred",
            );
            self.call_site(&mut edge, Some(from), name);
            if let Some(sites) = self.sites {
                sites.record_offsets(&edge, name, offset, [at]);
            }
            emit(edge);
        }
        true
    }

    // A Kotlin implicit import cannot be displaced by a method that
    // needs a different receiver. Qualified calls have their own lookup.
    pub(super) fn kotlin_bare_candidate(&self, from: Option<&Symbol>, to: &Symbol) -> bool {
        if self.source.language != "Kotlin"
            || to.kind != "method"
            || !matches!(to.name.as_str(), "print" | "println")
            || !crate::next::use_family("Kotlin")
        {
            return true;
        }
        let Some(caller) = from else { return false };
        let owner = if is_type(caller) {
            caller.id.as_str()
        } else {
            caller.container_id.as_str()
        };
        if owner.is_empty() || to.container_id.is_empty() {
            return false;
        }
        if owner == to.container_id.as_str() {
            return true;
        }
        let Some(supers) = self.kotlin_supers else {
            return false;
        };
        let mut seen = HashSet::new();
        let mut stack = vec![owner];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            for &base in supers.get(id).into_iter().flatten() {
                if base == to.container_id.as_str() {
                    return true;
                }
                stack.push(base);
            }
        }
        false
    }

    // Keep fast and full direct calls on the same declaration target.
    pub(super) fn direct_candidate(&self, s: &Symbol) -> bool {
        bind::rules(&s.language)
            .candidate
            .is_none_or(|allowed| allowed(self, s))
    }

    pub(super) fn scan(
        &self,
        from: Option<&Symbol>,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        let lang = self.source.language.as_str();
        let id = from.map_or(&self.source.id, |s| &s.id);
        let rules = bind::rules(lang);
        let methods = rules.methods;
        let eligible = |s: &&Symbol| {
            self.direct_candidate(s)
                && (methods || s.kind != "method")
                && (rules.names != Names::Namespaced || !is_type(s))
                && &s.id != id
                && (!s.local || from.is_some_and(|p| self.local_reachable(p, s)))
        };
        let masked = rules.mask.and_then(|mask| mask(self, block, offset));
        let block = masked.as_deref().unwrap_or(block);
        let julia_mask = (rules.names == Names::Julia).then(|| julia::mask(block));
        let mut names = if julia_mask.is_some() {
            std::collections::BTreeMap::new()
        } else if rules.names == Names::Namespaced {
            self.php_names(from, block, false, emit, None)
        } else if rules.names == Names::Scala {
            self.scala_names(block, offset, None, None)
        } else if lang == "C#" {
            self.csharp_bare_names(from, block, None)
        } else if rules.pass == FilePass::Go {
            full_go::bare_names(self.source, &self.file, block, false, None)
        } else {
            resolver::scan_names(
                block,
                false,
                self.source.call_language(),
                rules.names == Names::Python,
            )
        };
        if lang == "Rust" && self.source.use_rust_resolver() {
            if let Some(from) = from {
                self.rust_fast_calls(from, block, offset, &names, emit);
            }
            self.rust_bare_sites(block, offset, &mut names, None);
        }
        // A Zig call through a namespace path binds only to what the path
        // names, never to a bare name of its last segment.
        let mut zig = vec![];
        call_forms::extend(
            lang,
            julia_mask.as_deref().unwrap_or(block),
            &mut names,
            None,
            &mut |at| match (rules.names == Names::Zig)
                .then(|| self.zig_call(offset + at))
                .flatten()
            {
                None | Some(zig_paths::Named::Unknown) => true,
                Some(zig_paths::Named::To(to)) => {
                    zig.push((to, at));
                    false
                }
                Some(_) => false,
            },
        );
        for (to, _) in zig_paths::targets(from, zig) {
            emit(self.zig_relation(from, to));
        }
        if let Some(from) = from {
            self.restore_local_calls(from, &mut names);
        }
        let mut scratch = String::new();
        if let Some(augment) = rules
            .augment
            .filter(|_| lang != "Rust" || !self.source.use_rust_resolver())
        {
            augment(block, &mut scratch, &mut names);
        }
        let julia_scope = julia_mask
            .as_deref()
            .filter(|_| !names.is_empty())
            .and_then(|masked| julia::Scope::new(from, block, masked, &self.source.symbols));
        if let Some(extra) = self
            .js
            .get(self.source.path.as_str())
            .and_then(|scan| scan.calls.get(id))
        {
            for name in extra {
                names.insert(name.as_str(), false);
            }
        }
        let fixed_calls = rules.fixed_calls;
        for (name, callback_only) in names {
            if rules.script != Script::None && name.contains('.') {
                self.namespace_call(from, name, emit);
                continue;
            }
            if let (Some(select), Some(caller)) = (fixed_calls, from) {
                if self.emit_fixed_calls(select, caller, name, block, offset, emit) {
                    continue;
                }
            }
            if self.skip_name(from, name, block) {
                if let Some(r) = self.recursion(from, name, block, offset) {
                    emit(r);
                }
                continue;
            }
            let mut add = |to: &Symbol, confidence: f64, reason: &str, resolution: &str| {
                if callback_only && is_type(to) {
                    return;
                }
                emit(Relation {
                    from_id: id.clone(),
                    to_id: to.id.clone(),
                    kind: if is_type(to) { "CONSTRUCTS" } else { "CALLS" }.into(),
                    confidence: if from.is_some() {
                        confidence
                    } else {
                        confidence.min(0.8)
                    },
                    reason: if from.is_some() {
                        reason
                    } else {
                        "top-level call expression resolved to symbol"
                    }
                    .into(),
                    relation_scope: if resolution == "exact" {
                        "file"
                    } else {
                        "module"
                    }
                    .into(),
                    resolution: resolution.into(),
                    target_kind: "symbol".into(),
                    ..Default::default()
                });
            };
            if let Some(scope) = &julia_scope {
                match scope.resolution(name, self.file.get(name).map_or(&[], Vec::as_slice)) {
                    julia::Resolution::Generic => {}
                    julia::Resolution::Blocked => continue,
                    julia::Resolution::Method(to) => {
                        add(to, 0.92, call_forms::local_reason(lang, to), "exact");
                        continue;
                    }
                }
            }
            let targets = self
                .py
                .as_ref()
                .filter(|_| self.bindings.contains_key(name))
                .map(|scopes| scopes.targets(from, name));
            if targets.is_some_and(|targets| targets.is_empty()) {
                continue;
            }
            let sites = self.scoped_use(from, name);
            if let Some(sites) = sites {
                for pos in &sites.locals {
                    if let Some(binding) = self.destructured(name, *pos) {
                        let member = binding.member.as_deref().unwrap_or(name);
                        let mut targets = self
                            .global
                            .get(member)
                            .into_iter()
                            .flatten()
                            .copied()
                            .filter(eligible)
                            .filter(|s| {
                                js(&s.language)
                                    && binding.matches_call(&self.source.path, &s.file_path)
                            });
                        if let (Some(to), None) = (targets.next(), targets.next()) {
                            add(
                                to,
                                0.86,
                                "direct call expression resolved through import path",
                                "import_resolved",
                            );
                        }
                        continue;
                    }
                    if let Some(local) = self
                        .local_callable(name, *pos)
                        .filter(|s| from.is_none_or(|caller| caller.id != s.id))
                    {
                        add(local, 0.92, call_forms::local_reason(lang, local), "exact");
                    }
                }
                if !sites.imported {
                    continue;
                }
            }
            if targets.is_none() {
                let binding = self.bindings.get(name);
                let member = binding.and_then(|b| b.member.as_deref()).unwrap_or(name);
                if binding.is_some_and(|b| self.private_import(b, member)) {
                    continue;
                }
                if self
                    .constructor(from, member, binding, eligible)
                    .emit_constructor(&mut add)
                {
                    continue;
                }
            }
            let mut local = self
                .file
                .get(name)
                .filter(|_| sites.is_none())
                .into_iter()
                .flatten()
                .copied()
                .filter(eligible)
                .filter(|s| self.kotlin_bare_candidate(from, s));
            if let Some(to) = local.next() {
                // A captured or local parameter can hide a same-file class
                // even when the file has no corresponding import.
                if to.kind == "class"
                    && targets.is_none()
                    && self
                        .py
                        .as_ref()
                        .is_some_and(|scopes| !scopes.generic_allowed(from, name))
                {
                    continue;
                }
                if local.next().is_none() && self.bare_reaches(from, name, to) != Some(false) {
                    add(to, 0.92, call_forms::local_reason(lang, to), "exact")
                }
                continue;
            }
            if self.stores.pinia(name) {
                // The local binding shadows the import; no external fallback.
                continue;
            }
            let bound = self.bindings.get(name);
            let member = bound.and_then(|b| b.member.as_deref());
            let local_name = name;
            let name = member.unwrap_or(name);
            if let Some((to, c, reason, _, resolution)) = self.alias_edge(from, name, bound) {
                add(to, c, reason, resolution);
                continue;
            }
            let bound_targets = targets
                .into_iter()
                .flatten()
                .map(|(target, module)| (target.as_str(), Some(module)));
            for (name, module) in bound_targets.chain(targets.is_none().then_some((name, None))) {
                let origin =
                    module.and_then(|m| self.modules.python_origin(&self.source.path, m, name));
                let name = origin.map_or(name, |(_, member)| member);
                let all = self.global.get(name).map_or(&[][..], Vec::as_slice);
                let candidates = all.iter().copied().filter(eligible).filter(|s| {
                    s.language == lang || (rules.script != Script::None && js(&s.language))
                });
                if let Some(bound) = self.bindings.get(local_name) {
                    let scoped;
                    let bound = if let Some((path, _)) = origin {
                        scoped = imports::Binding {
                            resolved: HashSet::from([path]),
                            ..Default::default()
                        };
                        &scoped
                    } else if let Some(module) = module.filter(|_| bound.raw.len() > 1) {
                        scoped = imports::Binding::python(module, name);
                        &scoped
                    } else {
                        bound
                    };
                    if targets.is_some() {
                        if self
                            .constructor(from, name, Some(bound), eligible)
                            .emit_constructor(&mut add)
                        {
                            continue;
                        }
                    }
                    let mut imported = candidates
                        .clone()
                        .filter(|s| bound.matches_call(&self.source.path, &s.file_path));
                    if let Some(to) = imported.next() {
                        let mut implementation = (!to.bodyless).then_some(to);
                        let mut single = true;
                        let mut overload =
                            !to.qualified_name.is_empty() && !to.file_path.is_empty();
                        for next in imported {
                            single = false;
                            overload &= to.file_path == next.file_path
                                && to.language == next.language
                                && to.qualified_name == next.qualified_name
                                && to.kind == next.kind;
                            if !next.bodyless && implementation.replace(next).is_some() {
                                overload = false
                            }
                        }
                        if let Some(target) = if single {
                            Some(to)
                        } else if overload {
                            implementation
                        } else {
                            None
                        } {
                            add(
                                target,
                                0.86,
                                "direct call expression resolved through import path",
                                "import_resolved",
                            );
                        }
                        continue;
                    }
                    if member.is_none() && rules.script != Script::None && !bound.missing_alias {
                        let mut exported = candidates.filter(|s| {
                            resolver::exported(s.signature.trim().as_bytes(), name.as_bytes())
                        });
                        if let (Some(s), None) = (exported.next(), exported.next()) {
                            add(
                                s,
                                0.64,
                                "JS/TS imported name matched unique exported workspace symbol",
                                "import_resolved",
                            );
                            continue;
                        }
                    }
                    let first = self.foreign.partition_point(|s| s.name.as_str() < name);
                    let mut foreign = all
                        .iter()
                        .chain(self.foreign[first..].iter().take_while(|s| s.name == name))
                        .copied()
                        .filter(eligible)
                        .filter(|s| bound.matches_call(&self.source.path, &s.file_path));
                    if let (Some(s), None) = (foreign.next(), foreign.next()) {
                        // Every path match counts toward ambiguity; a unique
                        // one binds only when the importer can load it.
                        if !full_calls::importable(lang, &s.language) {
                            continue;
                        }
                        add(
                            s,
                            0.84,
                            "direct call expression resolved through imported module path",
                            "import_resolved",
                        );
                    }
                } else if rules.sibling == bind::Sibling::Directory {
                    if dart::predeclared(name) {
                        continue;
                    }
                    if let Some(to) = dart::sibling(&self.source.path, candidates) {
                        add(
                            to,
                            0.8,
                            "direct call expression resolved to same-directory symbol",
                            "package",
                        );
                    }
                } else if rules.sibling == bind::Sibling::Package {
                    let mut sibling = candidates
                        .filter(|s| directory(&s.file_path) == directory(&self.source.path));
                    if let (Some(s), None) = (sibling.next(), sibling.next()) {
                        add(
                            s,
                            0.8,
                            "direct call expression resolved to same-package symbol",
                            "package",
                        );
                    }
                }
            }
        }
        if let Some(from) = from.filter(|_| rules.names == Names::Python) {
            self.dotted(Some(from), block, emit);
        }
    }
}
