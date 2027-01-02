use super::*;
use crate::syntax::swift_receivers::{Facts, ResultType, Value};

#[path = "static_self.rs"]
mod static_self;
pub(super) fn mask(block: &str) -> String {
    let no_text = re!(r#"(?s)""".*?(?:"""|$)"#)
        .replace_all(block, |c: &regex::Captures| " ".repeat(c[0].len()));
    resolver::masked(&no_text)
}
pub(super) fn variables(from: &Symbol, block: &str, idx: &Index<'_>, vars: &mut Variables) {
    for c in re!(r"\b\w+\s+(\w+)\s*:\s*(?:(?:inout|any|some)\s+)?([A-Z][\w.]*)")
        .captures_iter(&from.signature)
    {
        vars.methods
            .entry(c[1].to_owned())
            .or_insert((c[2].to_owned(), Source::Parameter));
    }
    let mut annotations = variables::Annotations::default();
    for c in
        re!(r"\b(?:var|let)\s+(\w+)\s*(?::\s*([A-Z][\w.]*)|=\s*([A-Z]\w*(?:\.[A-Z]\w*)+)\s*\()")
            .captures_iter(block)
    {
        if let Some(annotation) = c.get(2).or_else(|| c.get(3)) {
            annotations.record(&c[1], annotation.as_str());
        }
    }
    for (name, ty) in annotations.finish() {
        vars.methods.entry(name).or_insert((ty, Source::Local));
    }
    if let Some(cases) = idx.swift_cases.get(from.file_path.as_str()) {
        for c in re!(r"\bcase\s+(?:(?:var|let)\s+)?\.(\w+)\s*\(\s*(?:(?:var|let)\s+)?(\w+)\s*\)")
            .captures_iter(block)
        {
            if let Some(ty) = cases.get(&c[1]) {
                vars.methods
                    .entry(c[2].to_owned())
                    .or_insert((ty.clone(), Source::Local));
            }
        }
    }
}

pub(in crate::edges::full_calls) fn swift_cases(file: &File) -> HashMap<String, String> {
    let text = mask(&String::from_utf8_lossy(&file.content));
    let mut cases = HashMap::new();
    for c in re!(r"(?m)^[ \t]*(?:(?:public|private|fileprivate|internal|package|indirect)\s+)*case\s+(\w+)\s*\(\s*(?:\w+\s*:\s*)?([A-Z][\w.]*)\s*\)").captures_iter(&text){
        cases.insert(c[1].to_owned(),c[2].to_owned());
    }
    cases
}

fn is_static_method(method: &Symbol) -> bool {
    method
        .signature
        .split_whitespace()
        .any(|word| matches!(word, "static" | "class"))
}

fn swift_owner(s: &Symbol) -> Option<&str> {
    s.qualified_name
        .strip_suffix(&s.name)
        .and_then(|v| v.strip_suffix('.'))
}
fn only<'a>(mut items: impl Iterator<Item = &'a Symbol>) -> Option<&'a Symbol> {
    match (items.next(), items.next()) {
        (Some(t), None) => Some(t),
        _ => None,
    }
}

impl Index<'_> {
    fn swift_field_type<'a>(
        &'a self,
        field: &'a Symbol,
        static_member: Option<bool>,
    ) -> Option<(&'a Symbol, &'a str)> {
        let facts = self.swift.get(field.file_path.as_str());
        let Some((value, is_static)) = facts.and_then(|f| f.fields.get(&field.source_start_byte))
        else {
            if facts.is_some_and(|f| !f.fields_only) {
                return None;
            }
            // An annotation may survive in the signature even when the
            // receiver parse could not recover the declaration.
            let ty = field
                .signature
                .strip_prefix(&field.name)?
                .trim()
                .trim_end_matches(['?', '!']);
            return (!ty.is_empty()).then_some((field, ty));
        };
        if static_member.is_some_and(|expected| expected != *is_static) {
            return None;
        }
        match value {
            Value::Typed(ty) => Some((field, ty)),
            Value::Factory(path, _) => {
                // Only follow a factory on the declaring type, with one known result.
                let (base, method) = path.rsplit_once('.')?;
                let owner = swift_owner(field)?;
                if base != "Self" && base != owner && Some(base) != owner.rsplit('.').next() {
                    return None;
                }
                let (factory, _) = self.lookup(&field.container_id, method)?;
                if factory.id.contains("#sig:") || !is_static_method(factory) {
                    return None;
                }
                let ResultType::Single(ty) = self
                    .swift
                    .get(factory.file_path.as_str())?
                    .results
                    .get(&factory.source_start_byte)?
                else {
                    return None;
                };
                Some((factory, ty))
            }
            _ => None,
        }
    }
}
impl Calls<'_> {
    pub(super) fn swift_protocol_call(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        site: &Site<'_>,
        confidence: f64,
        labels: &[Option<String>],
        declared: bool,
    ) -> Option<Relation> {
        let candidates = self
            .named(site.method)
            .filter(|s| s.language == "Swift" && s.kind == "method" && !s.bodyless);
        // A declared receiver already selects a unique implementation by name.
        // Use labels to disambiguate, or when the type comes from a scoped alias.
        let unique = only(candidates.clone());
        if (!declared || unique.is_none()) && labels.iter().flatten().any(|label| label != "_") {
            let matched = candidates.filter(|s| {
                idx.swift
                    .get(s.file_path.as_str())
                    .and_then(|facts| facts.parameters.get(&s.source_start_byte))
                    .is_some_and(|params| params.can_match(labels))
            });
            let to = only(matched).filter(|s| s.id != from.id)?;
            return Some(site.call(
                from,
                to,
                0.66,
                "Swift receiver call matched unique argument-label signature",
                "signature",
            ));
        }
        let to = unique?;
        (to.id != from.id).then(|| {
            site.call(
                from,
                to,
                confidence.min(0.7),
                "protocol-typed receiver call resolved to the unique implementing method",
                "name_only",
            )
        })
    }

    fn swift_member<'s>(
        &self,
        ty: &str,
        members: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> Option<&'s Symbol> {
        // Extension members have a qualified owner even when no type
        // declaration encloses the extension's source span.
        let named = |name| {
            members
                .clone()
                .filter(move |s| swift_owner(s) == Some(name))
        };
        let exact = named(ty);
        if exact.clone().next().is_some() {
            return only(exact);
        }
        if let Some((module, owner)) = ty.split_once('.') {
            let target = |s: &Symbol| {
                self.type_imports
                    .namespace(&s.file_path, s.source_start_byte)
            };
            let qualified = named(owner).filter(|s| target(s) == module);
            if qualified.clone().next().is_some() {
                return only(qualified);
            }
            // A loose source file has no target. Require an import to
            // treat Foo as a module rather than an unrelated owner.
            if self.type_imports.specs(&self.source.path).any(|path| {
                path == module || path.split_once('.').is_some_and(|(root, _)| root == module)
            }) {
                return only(named(owner).filter(|s| target(s).is_empty()));
            }
        }
        // A short annotation can omit outer types, never part of a name.
        only(members.filter(|s| {
            swift_owner(s)
                .and_then(|p| p.strip_suffix(ty))
                .is_some_and(|p| p.ends_with('.'))
        }))
    }

    fn swift_field<'s>(&self, idx: &'s Index<'_>, ty: Option<&str>, name: &str) -> Option<&'s str> {
        let fields = idx.swift_fields.get(name)?.iter().copied();
        let field = if let Some(ty) = ty {
            self.swift_member(ty, fields)
        } else {
            only(fields)
        }?;
        idx.swift_field_type(field, None).map(|(_, ty)| ty)
    }

    // Resolve the receiver before choosing a property. Inside Outer, a
    // sibling Other.Inner must not compete with Outer.Inner for Inner.x.
    fn swift_scoped_type<'s>(&'s self, from: &Symbol, ty: &'s str) -> &'s str {
        let leaf = ty.rsplit('.').next().unwrap_or(ty);
        self.named(leaf)
            .filter(|s| s.language == "Swift" && is_type(s))
            .map(|s| s.qualified_name.as_str())
            .filter(|name| {
                name.strip_suffix(ty).is_some_and(|prefix| {
                    prefix.ends_with('.') && from.qualified_name.starts_with(prefix)
                })
            })
            .max_by_key(|name| name.len())
            .unwrap_or(ty)
    }

    pub(super) fn swift_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        vars: &Variables,
        calls: &mut [Site<'_>],
        typed: &HashSet<usize>,
        emit: &mut dyn FnMut(Relation),
    ) {
        if crate::next::selected("Swift") {
            self.swift_static_self(from, block, calls, emit);
        }
        let types: HashMap<&str, &str> = vars
            .methods
            .iter()
            .map(|(n, (ty, _))| (n.as_str(), self.swift_scoped_type(from, ty)))
            .collect();
        let mut tails = HashSet::new();
        for c in re!(r"\b([a-z_]\w*)[!?]?\s*\.\s*([a-z_]\w*)[!?]?\s*\.\s*([A-Za-z_]\w*)\s*[({]")
            .captures_iter(block)
        {
            let (Some(base), Some(prop), Some(method)) = (c.get(1), c.get(2), c.get(3)) else {
                continue;
            };
            let (prop, method) = (prop.as_str(), method.as_str());
            tails.insert((prop, method));
            if c.get(3).is_some_and(|m| typed.contains(&m.start()))
                || block[..base.start()]
                    .trim_end()
                    .ends_with(['.', '$', ')', ']', '!', '?'])
                || matches!(&c[1], "self" | "super")
                || calls
                    .iter()
                    .any(|a| a.resolved && a.receiver == prop && a.method == method)
            {
                continue;
            }
            let base = types.get(&c[1]).copied();
            let Some(ty) = self.swift_field(idx, base, prop) else {
                continue;
            };
            let Some(to) = self
                .nearest(idx, from, ty, Some(method))
                .and_then(|s| idx.lookup(&s.id, method))
                .map(|p| p.0)
                .or_else(|| {
                    self.swift_member(ty, self.named(method).filter(|s| s.kind == "method"))
                })
            else {
                continue;
            };
            if to.id == from.id {
                continue;
            }
            let (score, why, resolution) = if base.is_some() {
                (
                    0.75,
                    "method call resolved via typed property of chained receiver",
                    "type_inferred",
                )
            } else {
                (
                    0.68,
                    "chained receiver typed via workspace-unique Swift property",
                    "name_only",
                )
            };
            let mut r = resolved_call(from, to, score, why, scope(from, to), resolution);
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("{}.{prop}.{method}", &c[1]),
            );
            emit(r);
        }
        let mut nested = HashMap::new();
        for c in re!(r"\b(?:var|let)\s+(\w+)\s*=\s*(\w+)((?:[!?]?\.\w+)+)").captures_iter(block) {
            let Some(c_match0) = c.get(0) else {
                continue;
            };
            let rest = block[c_match0.end()..]
                .split('\n')
                .next()
                .unwrap_or_default()
                .trim_start_matches(['!', '?'])
                .trim();
            if !rest.is_empty() && !rest.starts_with(['{', ',']) && !rest.starts_with("else") {
                continue;
            }
            let Some(mut ty) = types.get(&c[2]).copied() else {
                continue;
            };
            for hop in c[3]
                .split('.')
                .skip(1)
                .map(|h| h.trim_end_matches(['?', '!']))
            {
                if matches!(hop, "first" | "last")
                    && ty.starts_with('[')
                    && ty.ends_with(']')
                    && !ty.contains(':')
                {
                    ty = &ty[1..ty.len() - 1];
                } else {
                    ty = self.swift_field(idx, Some(ty), hop).unwrap_or_default()
                }
            }
            if ty.contains('.') && ty.split('.').all(crate::unicode::capitalised) {
                if let Some(binding) = c.get(1) {
                    nested.insert(binding.as_str(), ty);
                }
            }
        }
        for call in calls.iter_mut().filter(|c| !c.resolved) {
            if let Some(ty) = nested.get(call.receiver) {
                if let Some(to) = self.swift_member(
                    ty,
                    self.named(call.method)
                        .filter(|s| s.kind == "method" && s.id != from.id),
                ) {
                    emit(call.call(
                        from,
                        to,
                        0.75,
                        "method call resolved via nested-type property-chain local receiver",
                        "type_inferred",
                    ));
                    call.resolved = true;
                }
            }
        }
        for c in re!(r"\b(\w+)\s*[!?]?\.\s*(\w+)\s*\(").captures_iter(block) {
            let Some(c_match1) = c.get(1) else {
                continue;
            };
            let receiver = c_match1.as_str();
            let Some(c_match2) = c.get(2) else {
                continue;
            };
            let method = c_match2.as_str();
            if c.get(2).is_some_and(|m| typed.contains(&m.start()))
                || block[..c_match1.start()].trim_end().ends_with('.')
                || tails.contains(&(receiver, method))
                || calls
                    .iter()
                    .any(|a| a.receiver == receiver && a.method == method && a.resolved)
            {
                continue;
            }
            let Some(c_match0) = c.get(0) else {
                continue;
            };
            let open = c_match0.end() - 1;
            let Some(end) = idioms::after_args(block, open) else {
                continue;
            };
            let labels: HashSet<_> = re!(r"(?:^|,)\s*(\w+)\s*:")
                .captures_iter(&block[open + 1..end - 1])
                .filter_map(|m| m.get(1).map(|label| label.as_str()))
                .collect();
            if labels.is_empty() {
                continue;
            }
            let candidates = self.named(method).filter(|s| {
                s.kind == "method"
                    && s.language == "Swift"
                    // A protocol requirement is not a second implementation.
                    && !s.bodyless
                    && re!(r"[(,]\s*(\w+)(?:\s+\w+)?\s*:")
                        .captures_iter(&s.signature)
                        .any(|l| labels.contains(&l[1]))
            });
            if let Some(to) = only(candidates).filter(|s| s.id != from.id) {
                emit(
                    Site {
                        receiver,
                        method,
                        arg_open: Some(open),
                        resolved: true,
                    }
                    .call(
                        from,
                        to,
                        0.66,
                        "Swift receiver call matched unique argument-label signature",
                        "signature",
                    ),
                );
            }
        }
    }
}

impl<'a> Index<'a> {
    fn swift_binding<'b>(
        &self,
        facts: &'b Facts,
        owner: &str,
        name: &str,
        at: usize,
    ) -> Option<&'b Value> {
        let lookup = |name: &str, at| {
            facts.binding(name, at).or_else(|| {
                // A method can follow an alias out to a file-level initializer.
                // Unresolved names there cannot refer to the caller's members.
                if !owner.is_empty() && facts.type_start(at).is_none() {
                    return Some(facts.globals.get(name).unwrap_or(&Value::Unknown));
                }
                // A member hides a file-level name even when its type is unknown.
                let global = facts.globals.get(name)?;
                self.field_declaration(owner, name)
                    .is_none()
                    .then_some(global)
            })
        };
        let mut value = lookup(name, at)?;
        // Follow aliases at the initializer's position. File-level aliases
        // can point forward or form cycles, so bound the traversal.
        for _ in 0..32 {
            let Value::Alias(rhs, start) = value else {
                return Some(value);
            };
            let Some(next) = lookup(rhs, *start) else {
                return Some(value);
            };
            value = next;
        }
        Some(&Value::Unknown)
    }

    pub(super) fn swift_variable<'b>(
        &'b self,
        from: &Symbol,
        vars: &'b Variables,
        name: &str,
        at: usize,
    ) -> Option<(&'b str, Source)> {
        let path = from.file_path.as_str();
        // The unscoped annotation map can include declarations in sibling blocks.
        // A lexical binding, even one of unknown type, takes precedence.
        if let Some(value) = self
            .swift
            .get(path)
            .filter(|facts| !facts.fields_only)
            .and_then(|facts| self.swift_binding(facts, &from.container_id, name, at))
        {
            return match value {
                Value::Parameter(ty) => Some((ty, Source::Parameter)),
                Value::Typed(ty) => Some((ty, Source::Local)),
                Value::CasePayload(case) => self
                    .swift_cases
                    .get(path)?
                    .get(case)
                    .map(|ty| (ty.as_str(), Source::Local)),
                _ => None,
            };
        }
        if let Some((ty, source)) = vars.methods.get(name) {
            return Some((ty, *source));
        }
        self.swift_property(&from.container_id, name, is_static_method(from))
            .map(|(_, ty)| (ty, Source::Property))
    }

    fn swift_property(
        &self,
        owner: &str,
        name: &str,
        static_member: bool,
    ) -> Option<(&Symbol, &str)> {
        let field = self.field_declaration(owner, name)?;
        self.swift_field_type(field, Some(static_member))
    }
}

impl Calls<'_> {
    // Keep the declaration that supplies each type. Its imports and file,
    // not the call site's, determine which declaration the type names.
    fn swift_value<'a>(
        &'a self,
        idx: &'a Index<'a>,
        from: &'a Symbol,
        value: &'a Value,
    ) -> Option<(&'a Symbol, &'a str)> {
        let (factory, element) = match value {
            Value::Typed(ty) | Value::Parameter(ty) => return Some((from, ty)),
            Value::MethodResult(ty, method) => {
                let owner = self.receiver_owner(idx, from, ty, Some(method))?;
                let (factory, _) = idx.lookup(&owner.id, method)?;
                (factory, None)
            }
            Value::Factory(name, element) => {
                let targets = self.targets(Some(from), name, true);
                let [target] = targets.as_slice() else {
                    return None;
                };
                // A nearest namesake does not establish a return type.
                if target.relation_scope == "file" && target.resolution == "name_only" {
                    return None;
                }
                let factory = self
                    .named(name)
                    .find(|s| s.id == target.to_id && s.language == "Swift")?;
                (factory, *element)
            }
            _ => return None,
        };
        if factory.id.contains("#sig:") {
            return None;
        }
        let result = idx
            .swift
            .get(factory.file_path.as_str())?
            .results
            .get(&factory.source_start_byte)?;
        match (result, element) {
            (ResultType::Single(ty), None) => Some((factory, ty)),
            (ResultType::Tuple(items), Some(i)) => Some((factory, items.get(i)?)),
            _ => None,
        }
    }

    // A bare name can reach a method through the enclosing self. A
    // same-file free function is the fallback when no member shadows it.
    pub(in crate::edges) fn swift_bare_candidate(
        &self,
        from: Option<&Symbol>,
        to: &Symbol,
    ) -> bool {
        if self.source.language != "Swift"
            || !crate::edges::resolver::formerly_filtered(&to.name)
            || !crate::next::use_family("Swift")
        {
            return true;
        }
        let scope = from.map(|caller| self.swift_enclosing_method(caller));
        let reachable = |method: &Symbol| {
            let Some(caller) = scope else { return false };
            if method.container_id.is_empty()
                || is_static_method(caller) != is_static_method(method)
            {
                return false;
            }
            let owner = if is_type(caller) {
                caller.id.as_str()
            } else {
                caller.container_id.as_str()
            };
            !owner.is_empty()
                && (owner == method.container_id.as_str()
                    || self
                        .hierarchy
                        .is_some_and(|idx| idx.extends(owner, &method.container_id)))
        };
        match to.kind.as_str() {
            "method" => reachable(to),
            "function" if !to.local && scope.is_some_and(|s| !s.container_id.is_empty()) => !self
                .file
                .get(to.name.as_str())
                .into_iter()
                .flatten()
                .any(|s| s.kind == "method" && reachable(s)),
            _ => true,
        }
    }

    // A local function captures the enclosing method's self.
    pub(super) fn swift_enclosing_method<'s>(&'s self, mut from: &'s Symbol) -> &'s Symbol {
        while from.kind == "function" && !from.container_id.is_empty() {
            let Some(parent) = self.source.symbols.iter().find(|s| {
                s.id == from.container_id && s.source_start_byte < from.source_start_byte
            }) else {
                break;
            };
            from = parent;
        }
        from
    }

    pub(super) fn swift_typed_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        vars: &Variables,
        emit: &mut dyn FnMut(Relation),
    ) -> HashSet<usize> {
        let mut handled = HashSet::new();
        let Some(facts) = idx.swift.get(from.file_path.as_str()) else {
            return handled;
        };
        let scope = self.swift_enclosing_method(from);
        let enclosing = scope.container_id.as_str();
        let is_static = is_static_method(scope);
        let property = |name: &str| idx.swift_property(enclosing, name, is_static);
        let binding = |name: &str, at: usize| idx.swift_binding(facts, enclosing, name, at);
        let local = |name: &str, at: usize| match binding(name, at) {
            Some(Value::Property(field) | Value::Alias(field, _)) => property(field),
            Some(value) => self.swift_value(idx, from, value),
            None => vars
                .methods
                .get(name)
                .filter(|(_, s)| matches!(s, Source::Parameter))
                .map(|(ty, _)| (from, ty.as_str()))
                .or_else(|| property(name)),
        };
        for (&at, site) in facts.calls.range(offset..offset + block.len()) {
            if site.receiver.start < offset
                || (from.source_end_byte > from.source_start_byte
                    && !(from.source_start_byte..from.source_end_byte).contains(&at))
            {
                continue;
            }
            let Some(name) = block.get(site.receiver.start - offset..site.receiver.end - offset)
            else {
                continue;
            };
            let Some(method) = block.get(at - offset..site.method_end - offset) else {
                continue;
            };
            let position = at - offset;
            if site
                .function_start
                .is_some_and(|start| start > from.source_start_byte)
            {
                handled.insert(position);
                continue;
            }
            let (owner, protocol, confidence, reason) = if name == "Self" {
                (
                    enclosing,
                    false,
                    0.9,
                    "Swift Self resolved to the enclosing type",
                )
            } else {
                let (typed, source) = if let Some((base, prop)) = name.rsplit_once('.') {
                    let base = base.trim();
                    let prop = prop.trim();
                    let field = match base {
                        "self" => property(prop),
                        "Self" => idx.swift_property(enclosing, prop, true),
                        _ if crate::unicode::capitalised(base)
                            && !crate::unicode::capitalised(prop)
                            && binding(base, at).is_none() =>
                        {
                            self.nearest(idx, from, base, None)
                                .and_then(|ty| idx.swift_property(&ty.id, prop, true))
                        }
                        _ => continue,
                    };
                    if field.is_some() {
                        // The tail of a qualified access is not a local receiver.
                        handled.insert(position);
                    }
                    (field, Source::Property)
                } else {
                    match binding(name, at) {
                        Some(Value::Choice(branches)) => {
                            // Neither branch alone determines the receiver. Different
                            // types can still inherit the same method.
                            let [a, b] = branches.each_ref().map(|value| match value {
                                Value::Alias(rhs, start) => local(rhs, *start),
                                Value::Property(field) => property(field),
                                other => self.swift_value(idx, from, other),
                            });
                            let (Some(a), Some(b)) = (a, b) else {
                                continue;
                            };
                            let target = |(origin, ty)| {
                                let owner = self.receiver_owner(idx, origin, ty, Some(method))?;
                                idx.lookup(&owner.id, method).map(|(s, _)| &s.id)
                            };
                            if !matches!((target(a), target(b)), (Some(x), Some(y)) if x == y) {
                                handled.insert(position);
                                continue;
                            }
                            (Some(a), Source::Local)
                        }
                        Some(Value::Property(field) | Value::Alias(field, _)) => {
                            (property(field), Source::Local)
                        }
                        Some(value @ (Value::Factory(..) | Value::MethodResult(..))) => {
                            (self.swift_value(idx, from, value), Source::Factory)
                        }
                        Some(Value::Parameter(ty)) => {
                            (Some((from, ty.as_str())), Source::Parameter)
                        }
                        Some(Value::Typed(ty)) => (Some((from, ty.as_str())), Source::Local),
                        Some(Value::Element(rhs, start)) => (
                            local(rhs, *start).and_then(|(s, ty)| {
                                Some((s, ty.strip_prefix('[')?.strip_suffix(']')?))
                            }),
                            Source::Local,
                        ),
                        None if !matches!(vars.methods.get(name), Some((_, Source::Parameter))) => {
                            (property(name), Source::Property)
                        }
                        _ => continue,
                    }
                };
                let Some((origin, ty)) = typed else { continue };
                let Some(owner) = self.receiver_owner(idx, origin, ty, Some(method)) else {
                    continue;
                };
                let (score, why) = source.receiver_call();
                (owner.id.as_str(), owner.kind == "protocol", score, why)
            };
            let call = Site {
                receiver: name.strip_prefix("self.").unwrap_or(name),
                method,
                arg_open: None,
                resolved: true,
            };
            let resolved = idx.lookup(owner, method);
            if protocol && resolved.is_none_or(|(s, _)| s.bodyless) {
                let declared =
                    name.contains('.') || idx.swift_variable(scope, vars, name, at).is_some();
                if let Some(edge) = self.swift_protocol_call(
                    idx,
                    from,
                    &call,
                    confidence,
                    &site.argument_labels,
                    declared,
                ) {
                    if let Some(output) = self.sites {
                        output.token(&edge, method, at);
                    }
                    emit(edge);
                    handled.insert(position);
                    continue;
                }
                // More than one implementation can satisfy the requirement.
                // Keep the declaration instead of choosing an implementation.
            }
            let Some((target, inherited)) = resolved else {
                continue;
            };
            // The name index keeps one declaration per owner. For overloads,
            // accept only a unique match and suppress the name-only fallback.
            let target = if target.id.contains("#sig:") {
                handled.insert(position);
                let mut selected = None;
                for candidate in self
                    .named(method)
                    .filter(|s| s.kind == "method" && s.container_id == target.container_id)
                {
                    let Some(parameters) = idx
                        .swift
                        .get(candidate.file_path.as_str())
                        .and_then(|file| file.parameters.get(&candidate.source_start_byte))
                    else {
                        selected = None;
                        break;
                    };
                    if parameters.can_match(&site.argument_labels)
                        && selected.replace(candidate).is_some()
                    {
                        selected = None;
                        break;
                    }
                }
                let Some(selected) = selected else { continue };
                selected
            } else {
                target
            };
            if target.id == from.id
                || (target.bodyless && !protocol)
                || (name == "Self" && !is_static_method(target))
            {
                continue;
            }
            let inherited_reason;
            let reason = if inherited {
                inherited_reason = format!("{reason} (inherited from a base type)");
                &inherited_reason
            } else {
                reason
            };
            let edge = call.call(
                from,
                target,
                if inherited {
                    confidence.min(0.82)
                } else {
                    confidence
                },
                reason,
                "type_inferred",
            );
            if let Some(output) = self.sites {
                output.token(&edge, method, at);
            }
            emit(edge);
            handled.insert(position);
        }
        handled
    }
}

impl<'a> Calls<'a> {
    pub(super) fn swift_static_overload(
        &self,
        from: &Symbol,
        call: &Site<'_>,
        block: &str,
        current: &Symbol,
    ) -> Option<&'a Symbol> {
        let (owner, _) = current.qualified_name.rsplit_once('.')?;
        if current.container_id.is_empty()
            || is_static(current)
            || owner != call.receiver
            || owner.contains('.')
            || !crate::unicode::capitalised(owner)
            || !unshadowed_type(owner, &from.signature, block)
        {
            return None;
        }
        let methods = self
            .named(call.method)
            .filter(|m| m.container_id == current.container_id);
        let target = bind::swift_labels(call.method, block, call.arg_open?, true, methods)?;
        if target.file_path != self.source.path
            && target
                .signature
                .split_whitespace()
                .any(|w| matches!(w, "fileprivate" | "private"))
        {
            return None;
        }
        Some(target)
    }
}

// A capitalized value binding can have the same spelling as a type. Even
// without an inferred variable type, require every occurrence in the body
// to be a qualifier and reject potential parameter shadows in the signature.
fn unshadowed_type(owner: &str, signature: &str, block: &str) -> bool {
    !signature.contains(owner)
        && block.match_indices(owner).all(|(at, _)| {
            block[at + owner.len()..].trim_start().starts_with('.')
                && !block[..at].trim_end().ends_with('.')
        })
}

#[test]
fn swift_capitalized_value_hides_the_type_receiver() {
    assert!(!unshadowed_type(
        "Cache",
        "func f(_ Cache: Other)",
        "Cache.open(path)"
    ));
    assert!(!unshadowed_type(
        "Cache",
        "func f()",
        "let Cache = source; Cache.open(path)"
    ));
    assert!(!unshadowed_type(
        "Cache",
        "func f()",
        "source.Cache.open(path)"
    ));
    assert!(unshadowed_type(
        "Cache",
        "func f()",
        "Cache.make(); Cache.open(path)"
    ));
}

#[cfg(test)]
#[path = "phase1.rs"]
mod phase1;
