//! Bind native call expressions recorded by the two grammars. The Objective-C
//! resolver handles message sends separately, even inside a C++ method.
use super::*;
use crate::syntax::c_family::objcpp::{Call, Declaration, Facts as NativeFacts};

impl Calls<'_> {
    fn native_target<'a>(
        &'a self,
        facts: &NativeFacts,
        from: Option<&Symbol>,
        site: &Call,
        full: Option<&'a Index<'_>>,
    ) -> Option<&'a Symbol> {
        let name = site.name.as_str();
        let scope = |s: &Symbol| {
            facts
                .scopes
                .get(&s.source_start_byte)
                .map_or("", String::as_str)
        };
        let native = self
            .file
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                // Local methods are candidates only under the parsed class
                // owner. The lookup below must still select that exact scope.
                matches!(s.kind.as_str(), "function" | "method")
                    && (!s.local || (s.kind == "method" && facts.fields.contains_key(scope(s))))
                    && !facts.objc_starts.contains(&s.source_start_byte)
            });
        let prototype = |owner: &str| facts.prototypes.get(owner)?.get(name);
        // Namespace initializers have no caller to supply a lexical scope.
        let start = site
            .owner
            .as_deref()
            .or_else(|| from.map(scope))
            .or(site.initializer_scope.as_deref())
            .unwrap_or_default();
        let (owner, prototype) = facts.lookup_call(site, start, |candidate, at| {
            if facts
                .fields
                .get(candidate)
                .is_some_and(|fields| fields.contains_key(name))
                || facts.namespace_value(candidate, name, at).is_some()
            {
                return Declaration::Blocked;
            }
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
            let ty = facts.types.get(candidate).and_then(|types| types.get(name));
            match first {
                Some(pos) if visible(pos) => Declaration::Visible,
                // A class name is also injected into its own scope.
                _ if class && candidate.rsplit("::").next() == Some(name) => Declaration::Blocked,
                _ if ty.is_some_and(|&pos| visible(pos)) => Declaration::Blocked,
                Some(_) => Declaration::Later,
                None => Declaration::Missing,
            }
        })?;
        let local = native.filter(|s| scope(s) == owner);
        if prototype.is_none() && local.clone().nth(1).is_some() {
            if let Some(target) = from.and_then(|from| {
                forwarded_lvalue(&self.source.content, from, site.at, name, local.clone())
            }) {
                return Some(target);
            }
        }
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

// Resolve a first-statement forwarder only after ordinary lookup has
// established one local overload group. A named by-value parameter is an
// lvalue. Do not rank conversions, cv-qualification, pointers or templates.
fn forwarded_lvalue<'a>(
    source: &[u8],
    from: &Symbol,
    at: usize,
    name: &str,
    choices: impl Iterator<Item = &'a Symbol>,
) -> Option<&'a Symbol> {
    fn ident(s: &str) -> bool {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }
    if from.kind != "function" {
        return None;
    }
    let before = std::str::from_utf8(source.get(from.source_start_byte..at)?).ok()?;
    let tail = source
        .get(at..)?
        .strip_prefix(name.as_bytes())?
        .trim_ascii_start()
        .strip_prefix(b"(")?;
    let arg = std::str::from_utf8(tail.get(..tail.iter().position(|&b| b == b')')?)?)
        .ok()?
        .trim();
    let ty =
        crate::edges::overloads::forwarded_parameter(before, before.len(), from, arg, |param| {
            let mut parts = param.split_ascii_whitespace();
            let ty = parts.next()?;
            let var = parts.next()?;
            // Pointer parameters other than the forwarded value do not
            // participate. A forwarded pointer must never match a value.
            if parts.next().is_some() || !ident(ty) {
                return None;
            }
            if let Some(var) = var.strip_prefix('*') {
                return ident(var).then_some((var, ""));
            }
            ident(var).then_some((var, ty))
        })?;
    if ty.is_empty() {
        return None;
    }
    let mut selected = None;
    for to in choices {
        if to.kind != "function"
            || to.bodyless
            || to.source_start_byte >= at
            || to.declaration_line != 0
        {
            return None;
        }
        let (head, rest) = to.signature.split_once('(')?;
        if !head.trim_end().ends_with(name) || head.contains('<') {
            return None;
        }
        let (param, suffix) = rest.split_once(')')?;
        let (expected, var) = param.split_once('&')?;
        if !ident(expected.trim()) || !ident(var.trim()) || !suffix.trim().is_empty() {
            return None;
        }
        if expected.trim() == ty && selected.replace(to).is_some() {
            return None;
        }
    }
    selected
}

#[test]
fn objcpp_reference_overloads_require_an_unshadowed_forwarded_value() {
    let src = b"void write(View *v, Point p) { normalize(p); }";
    let make = |sig: &str| Symbol {
        kind: "function".into(),
        signature: sig.to_owned().into(),
        ..Default::default()
    };
    let caller = make("void write(View *v, Point p)");
    let scalar = make("inline void normalize(Scalar &n)");
    let point = make("inline void normalize(Point &p)");
    let cv = make("inline void normalize(const Point &p)");
    let resolve = |src: &[u8], options: &[&Symbol]| {
        let at = src.windows(9).position(|w| w == b"normalize")?;
        forwarded_lvalue(src, &caller, at, "normalize", options.iter().copied())
            .map(|s| s.signature.to_string())
    };
    assert_eq!(
        resolve(src, &[&scalar, &point]).as_deref(),
        Some(point.signature.as_str())
    );
    assert!(resolve(src, &[&scalar, &point, &cv]).is_none());
    assert!(resolve(
        b"void write(View *v, Point p) { normalize(v); }",
        &[&scalar, &point]
    )
    .is_none());
    assert!(resolve(
        b"void write(View *v, Point p) { { Scalar p; normalize(p); } }",
        &[&scalar, &point]
    )
    .is_none());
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
