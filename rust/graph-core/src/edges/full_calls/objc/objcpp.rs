//! Bind native call expressions recorded by the two grammars. The Objective-C
//! resolver handles message sends separately, even inside a C++ method.
use super::*;
use crate::syntax::c_family::objcpp::{Call, Facts as NativeFacts};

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
        let scope = |s: &Symbol| facts.scopes.get(&s.source_start_byte).map(String::as_str);
        // Search outwards for a bare call. A namespace initializer has
        // a lexical scope even though the edge starts at the file.
        let mut owner = site.owner.as_deref();
        if owner.is_none() {
            owner = from.and_then(scope).or(site.initializer_scope.as_deref());
            'lexical: while let Some(enclosing) = owner {
                // Search the class and its bases before the enclosing
                // namespace. A base's own namespace is not on this path.
                let mut current = enclosing;
                let mut remaining = facts.bases.len();
                loop {
                    if facts.namespace_value(current, name, site.at).is_some()
                        || facts
                            .fields
                            .get(current)
                            .is_some_and(|fields| fields.contains_key(name))
                    {
                        return None;
                    }
                    if native.clone().any(|s| scope(s) == Some(current)) {
                        owner = Some(current);
                        break 'lexical;
                    }
                    let Some(base) = facts.bases.get(current) else {
                        break;
                    };
                    remaining = remaining.checked_sub(1)?;
                    current = base.as_deref()?;
                }
                owner = enclosing.rsplit_once("::").map(|p| p.0);
            }
            if owner.is_none() && site.file_value {
                return None;
            }
        }
        // An explicit leading :: with no owner selects file scope even
        // when a field or method in the enclosing class has the same name.
        let owner = owner.filter(|o| !o.is_empty());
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
        let prototype = owner
            .is_none()
            .then(|| facts.prototypes.get(name))
            .flatten();
        if let Some(target) = definition {
            let signature = |s: &Symbol| facts.parameters.get(&s.source_start_byte);
            if let Some(decl) = declaration {
                if signature(decl)? != signature(target)? {
                    return None;
                }
            }
            if let Some(key) = prototype {
                if key.as_ref()? != signature(target)? {
                    return None;
                }
            }
            return Some(target);
        }
        if declaration.is_some() {
            return declaration;
        }
        // A name match in another translation unit alone proves nothing.
        let key = prototype?.as_ref()?;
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
            let (confidence, reason, resolution) =
                if local && facts.scopes.contains_key(&to.source_start_byte) {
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
