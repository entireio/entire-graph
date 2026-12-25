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
                let class = self.named(ty).find(|s| is_type(s));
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
        for _ in 0..32 {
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
                // A private property of an ancestor is not visible here. Only
                // names that can spell a type are read back, so only theirs
                // are checked.
                let hidden = kotlin
                    && owner != declaring
                    && field.name.starts_with(char::is_uppercase)
                    && self
                        .modules
                        .file(&field.file_path)
                        .and_then(|f| {
                            let text = std::str::from_utf8(&f.content).ok()?;
                            text.lines()
                                .nth(field.start_line.saturating_sub(1))
                                .map(str::to_owned)
                        })
                        .is_some_and(|line| {
                            // `private` in this property's own modifiers.
                            re!(r"\bprivate\s+(?:(?:open|override|final|lateinit|const|internal|protected|public)\s+|@[\w.:]+(?:\([^)]*\))?\s+)*(?:val|var)\s+([A-Za-z_]\w*)")
                                .captures_iter(&line)
                                .any(|c| c[1] == *field.name)
                        });
                if kotlin && !hidden {
                    // A property initialized with an object, as in
                    // `val Fallback = ui.Fallback`, has that object's type.
                    let alias = || {
                        let file = self.modules.file(&field.file_path)?;
                        let text = std::str::from_utf8(&file.content).ok()?;
                        let line = text.lines().nth(field.start_line.saturating_sub(1))?;
                        re!(r"=\s*(?:[a-z_]\w*\.)*([A-Z]\w*)\s*(?:;|//|$)")
                            .captures(line)
                            .map(|c| c[1].to_owned())
                    };
                    vars.properties
                        .entry(field.name.clone())
                        .or_insert_with(|| {
                            (
                                ty.clone().or_else(alias).unwrap_or_default(),
                                Source::Property,
                            )
                        });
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
