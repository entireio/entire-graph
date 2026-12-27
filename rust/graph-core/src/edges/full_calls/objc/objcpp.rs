//! Bind native call expressions recorded by the two grammars. The Objective-C
//! resolver handles message sends separately, even inside a C++ method.
use super::*;
use crate::syntax::c_family::objcpp::{enclosing_scopes, Call, Facts as NativeFacts};

enum Lookup<'a> {
    Missing,
    Later,
    Blocked,
    // A using-declaration and a directive can reach the same function.
    Callable(&'a str),
}

// For a bare name, a using-directive contributes at the nearest namespace
// enclosing both the directive and its target. A nearer declaration wins.
fn common_namespace<'a>(scope: &'a str, target: &str) -> &'a str {
    enclosing_scopes(scope)
        .find(|&s| {
            target == s
                || target
                    .strip_prefix(s)
                    .is_some_and(|rest| rest.starts_with("::"))
        })
        .unwrap_or_default()
}

// Bare calls search the class and its bases before the enclosing
// namespace. A base's own namespace is not on this path.
fn native_owner<'a>(
    facts: &'a NativeFacts,
    site: &Call,
    start: &'a str,
    at: usize,
    qualified: bool,
    lookup: impl Fn(&'a str) -> Lookup<'a>,
) -> Option<&'a str> {
    let name = site.name.as_str();
    let mut later_competitor = false;
    let mut deferred = HashMap::<_, Vec<_>>::new();
    let mut nominated = HashSet::new();
    for enclosing in enclosing_scopes(start) {
        let mut current = enclosing;
        let mut remaining = facts.bases.len();
        loop {
            if current.is_empty() && site.file_value
                || facts
                    .fields
                    .get(current)
                    .is_some_and(|fields| fields.contains_key(name))
            {
                return None;
            }
            let mut found = None;
            let mut pending = deferred.remove(current).unwrap_or_default();
            let mut next = Some(current);
            while let Some(scope) = next {
                for candidate in facts.namespace_scopes(scope) {
                    if facts.namespace_value(candidate, name, at).is_some() {
                        return None;
                    }
                    match lookup(candidate) {
                        Lookup::Missing => {}
                        Lookup::Later => later_competitor |= !candidate.is_empty(),
                        Lookup::Blocked => return None,
                        Lookup::Callable(origin) => {
                            if found.is_some_and(|(_, other)| other != origin) {
                                return None;
                            }
                            if found.is_none() || candidate == origin {
                                found = Some((candidate, origin));
                            }
                            // Qualified lookup follows explicit and implicit
                            // directives only on a miss in this namespace.
                            if qualified {
                                break;
                            }
                        }
                    }
                    for directive in facts.directives.get(candidate).into_iter().flatten() {
                        if directive.start > at
                            || directive
                                .block_end
                                .is_some_and(|end| qualified || at >= end)
                        {
                            continue;
                        }
                        let target = directive.owner.as_deref()?;
                        // A namespace can be nominated repeatedly or in a cycle.
                        if !nominated.insert(target) {
                            continue;
                        }
                        let level = if qualified {
                            current
                        } else {
                            common_namespace(current, target)
                        };
                        if level == current {
                            pending.push(target);
                        } else {
                            deferred.entry(level).or_default().push(target);
                        }
                    }
                }
                next = pending.pop();
            }
            if let Some((candidate, _)) = found {
                return Some(candidate);
            }
            if qualified {
                return Some(current);
            }
            // A header could declare either later function. Only infer a
            // file-scope target after exhausting visible names, with no
            // competing declaration in a nearer namespace.
            if current.is_empty() {
                return (!later_competitor).then_some(current);
            }
            let Some(base) = facts.bases.get(current) else {
                break;
            };
            remaining = remaining.checked_sub(1)?;
            current = base.as_deref()?;
        }
    }
    None
}

impl Calls<'_> {
    fn native_target<'a>(
        &'a self,
        facts: &NativeFacts,
        from: Option<&Symbol>,
        site: &Call,
        full: Option<&'a Index<'_>>,
    ) -> Option<&'a Symbol> {
        let name = site.name.as_str();
        let native = self
            .file
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                !s.local
                    && matches!(s.kind.as_str(), "function" | "method")
                    && !facts.objc_starts.contains(&s.source_start_byte)
            });
        let scope = |s: &Symbol| {
            facts
                .scopes
                .get(&s.source_start_byte)
                .map_or("", String::as_str)
        };
        let prototype = |owner: &str| facts.prototypes.get(owner)?.get(name);
        // Namespace initializers have no caller to supply a lexical scope.
        let mut start = site
            .owner
            .as_deref()
            .or_else(|| from.map(scope))
            .or(site.initializer_scope.as_deref())
            .unwrap_or_default();
        let imports = facts.imports.get(name).into_iter().flatten();
        let mut at = site.at;
        let mut qualified = site.owner.is_some();
        let owner = loop {
            let mut declarations = imports.clone().filter(|i| i.start <= at);
            let owner = native_owner(facts, site, start, at, qualified, |candidate| {
                // A member body sees the complete class. In a namespace
                // only a visible function can hide a same-scope type.
                let class = facts.fields.contains_key(candidate);
                let visible = |pos| pos <= at || class;
                let first = native
                    .clone()
                    .filter(|s| scope(s) == candidate)
                    .map(|s| s.source_start_byte)
                    .chain(prototype(candidate).map(|p| p.start))
                    .min();
                let mut imported = declarations.clone().filter(|i| i.scope == candidate);
                if let Some(import) = imported.next() {
                    // Do not choose among overloads from different scopes.
                    if first.is_some_and(visible) || imported.any(|i| i.owner != import.owner) {
                        return Lookup::Blocked;
                    }
                    return Lookup::Callable(&import.owner);
                }
                let ty = facts.types.get(candidate).and_then(|types| types.get(name));
                match first {
                    Some(pos) if visible(pos) => Lookup::Callable(candidate),
                    // A class name is also injected into its own scope.
                    _ if class && candidate.rsplit("::").next() == Some(name) => Lookup::Blocked,
                    _ if ty.is_some_and(|&pos| visible(pos)) => Lookup::Blocked,
                    Some(_) => Lookup::Later,
                    None => Lookup::Missing,
                }
            })?;
            let Some(first) = declarations.find(|i| i.scope == owner) else {
                break owner;
            };
            // Each hop is qualified and looks back to the point of import.
            start = &first.owner;
            at = first.start.checked_sub(1)?;
            qualified = true;
        };
        let local = native.filter(|s| scope(s) == owner);
        // Prefer a sole definition to its declaration. Do not break an
        // overload tie by order, distance, or the first matching spelling.
        let (mut declaration, mut definition) = (None, None);
        for s in local {
            let slot = if s.bodyless {
                &mut declaration
            } else {
                &mut definition
            };
            if slot.replace(s).is_some() {
                return None;
            }
        }
        let prototype = prototype(owner).filter(|p| p.start <= at);
        if let Some(target) = definition {
            let signature = |s: &Symbol| facts.parameters.get(&s.source_start_byte);
            if let Some(decl) = declaration {
                if signature(decl)? != signature(target)? {
                    return None;
                }
            }
            if let Some(decl) = prototype {
                if decl.parameters.as_ref()? != signature(target)? {
                    return None;
                }
            }
            return Some(target);
        }
        if declaration.is_some() {
            return declaration;
        }
        // A name match in another translation unit alone proves nothing.
        let key = prototype.filter(|p| p.external)?.parameters.as_ref()?;
        let [(unique, other)] = full?.objc.functions.get(name)?.as_slice() else {
            return None;
        };
        (Some(key) == *other).then_some(*unique)
    }

    pub(in crate::edges) fn objcpp_calls(
        &self,
        full: Option<&Index<'_>>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some(facts) = self.source.objcpp.as_deref() else {
            return;
        };
        let mut callers: Vec<_> = self
            .source
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "method" | "function") && !s.bodyless)
            .collect();
        callers.sort_by_key(|s| s.source_start_byte);
        // Both lists are in source order. Walk the nesting stack once per
        // list so a local class method owns its sites even inside a function.
        let caller_at = || {
            let mut remaining = callers.iter().copied().peekable();
            let mut active = Vec::new();
            move |at| {
                while let Some(s) = remaining.next_if(|s| s.source_start_byte <= at) {
                    active.push(s);
                }
                while active.last().is_some_and(|s| s.source_end_byte <= at) {
                    active.pop();
                }
                active.last().copied()
            }
        };
        if let Some(index) = full {
            let mut caller = caller_at();
            for send in &facts.objc.sends {
                if let Some(from) = caller(send.first.start) {
                    self.objc_messages(index, from, send.first.clone(), emit);
                }
            }
        }
        let mut caller = caller_at();
        for site in &facts.calls {
            let from = caller(site.at);
            if from.is_none() && (site.initializer_scope.is_none() || full.is_none()) {
                continue;
            }
            let Some(to) = self.native_target(facts, from, site, full) else {
                continue;
            };
            if from.is_some_and(|s| s.id == to.id) {
                continue;
            }
            let local = self.source.path == to.file_path;
            // A private file-level function still has a direct call. Its
            // lookup scope must not make the fast profile drop that edge.
            let qualified = local
                && facts
                    .scopes
                    .get(&to.source_start_byte)
                    .is_some_and(|owner| !facts.namespace_scopes("").any(|s| s == owner));
            let (confidence, reason, resolution) = if qualified {
                (
                    0.85,
                    "C++ call resolved by its declared receiver or qualified owner",
                    "type_inferred",
                )
            } else if local {
                (
                    0.92,
                    "direct call expression resolved to same-file symbol",
                    "exact",
                )
            } else {
                (
                    0.8,
                    "declared function resolved to a unique external definition",
                    "name_only",
                )
            };
            let mut r = Relation {
                record_type: "relation",
                from_id: from.map_or(&self.source.id, |s| &s.id).clone(),
                to_id: to.id.clone(),
                kind: "CALLS".into(),
                confidence,
                reason: reason.into(),
                relation_scope: if local { "file" } else { "module" }.into(),
                resolution: resolution.into(),
                target_kind: "symbol".into(),
                provenance: "EXTRACTED".into(),
                ..Default::default()
            };
            if full.is_some() {
                self.call_site(&mut r, from, &site.name);
            }
            if let Some(output) = self.sites {
                output.token(&r, &site.name, site.at);
            }
            emit(r);
        }
    }
}

#[cfg(test)]
#[test]
fn measured_calls_point_to_the_original_selector_and_member_tokens() {
    use crate::model::{File, Inventory};
    use std::cell::RefCell;

    let source = r#"class Ink { public: static int color() { return 1; } };
@implementation View
- (int)draw:(int)c { return c; }
- (int)paint { return [self draw:Ink::color()]; }
@end
"#;
    let mut inv = Inventory {
        key: "local/unit".into(),
        full: true,
        files: vec![File {
            id: "file:Ink.mm".into(),
            path: "Ink.mm".into(),
            language: "Objective-C++".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate_for_provider(&mut inv, 1, false, true);
    let sites = RefCell::new(Vec::new());
    let sink = |frame: crate::edges::scip::Frame<'_>| {
        if frame.kind == "CALLS" {
            sites.borrow_mut().extend(frame.sites);
        }
    };
    crate::resolve_with_sites(&mut inv, |_| {}, Some(&sink));
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut sites = sites.into_inner();
    sites.sort_unstable();
    assert_eq!(sites, [[3, 28, 3, 32], [3, 38, 3, 43]]);
}
